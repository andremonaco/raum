//! Integration test: spawn a session, drop the TmuxManager (simulating
//! an app exit), spawn a fresh TmuxManager on the same socket, assert the
//! session is still listed. Also exercises the control-mode client bridge
//! against a real tmux server.
//!
//! The test uses a *unique* socket name per run (pid + nanos suffix) so it
//! never clashes with the user's real `-L raum` socket or with a parallel test
//! worker. If `tmux` is missing from `$PATH`, the test is skipped early.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use raum_tmux::{TmuxManager, attach_via_control};

fn tmux_available() -> bool {
    Command::new("tmux")
        .arg("-V")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Kills the test's server however the test ends, so a failed assertion
/// leaves no tmux server behind.
struct KillServerOnDrop(TmuxManager);

impl Drop for KillServerOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill_server();
    }
}

/// Per-process socket counter. `SystemTime::now()` alone collides between
/// parallel test threads on fast macOS-arm64 runners (two threads can
/// observe the same nanosecond) — when that happened the threads shared a
/// tmux server and whichever finished first killed it out from under the
/// other, surfacing as `no server running` in capture-pane. Bumping a
/// monotonic counter here guarantees uniqueness even on a tie.
static SOCKET_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_socket() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = SOCKET_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("raum-test-{}-{}-{}", std::process::id(), nanos, seq)
}

/// Bring up a tmux server on `socket` with the lifetime options
/// already pinned so there's never a moment where the defaults could
/// shut it down. Must be called *before* `new_session` — order
/// matters: setting `exit-empty off` after the server is empty doesn't
/// resurrect it, and setting it after a session exists in macOS-CI
/// `respawn-pane -k` flows still races the kill-then-exec window.
///
/// `start-server \; set-option …` runs both in a single tmux command
/// chain so the options are in effect before the first `new-session`
/// returns.
fn start_server_with_pinned_lifetime(socket: &str) {
    let out = Command::new("tmux")
        .args([
            "-L",
            socket,
            "start-server",
            ";",
            "set-option",
            "-s",
            "exit-empty",
            "off",
            ";",
            "set-option",
            "-s",
            "exit-unattached",
            "off",
        ])
        .output()
        .expect("spawn tmux start-server");
    assert!(
        out.status.success(),
        "tmux start-server + set-option failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn recovers_session_across_manager_drops() {
    if !tmux_available() {
        eprintln!("recovery test: tmux not on PATH, skipping");
        return;
    }

    let socket = unique_socket();
    let _server = KillServerOnDrop(TmuxManager::with_socket(socket.clone()));
    let session_id = format!("recov-{}", std::process::id());

    // Phase 1 — spawn manager A, create a session, then drop A.
    {
        let mgr = TmuxManager::with_socket(socket.clone());
        let cwd = PathBuf::from("/tmp");
        mgr.new_session(&session_id, &cwd, None, None)
            .expect("new-session");
        // Verify it's listed from A's perspective.
        let listed = mgr.list_sessions().expect("list-sessions (A)");
        assert!(
            listed.iter().any(|s| s.id == session_id),
            "session should be visible from the spawning manager"
        );
        drop(mgr);
    }

    // Phase 2 — fresh manager B on the same socket should see the session.
    let mgr_b = TmuxManager::with_socket(socket.clone());
    let listed = mgr_b.list_sessions().expect("list-sessions (B)");
    assert!(
        listed.iter().any(|s| s.id == session_id),
        "session survives manager drop: {listed:?}"
    );

    // Cleanup — kill the test session and the whole test server.
    let _ = mgr_b.kill_session(&session_id);
}

/// Computer-restart recovery, end-to-end at the tmux-crate layer.
///
/// `recovers_session_across_manager_drops` only drops the Rust
/// `TmuxManager` and recreates one on the SAME live socket — the tmux server
/// survives, so that exercises the app-close/reopen case. The genuinely
/// dangerous case is a machine reboot: the `-L raum` server is GONE, every
/// session is dead, and the tracked `sessions.toml` rows are now stale. This
/// test simulates exactly that with `kill_server()` and then asserts the full
/// cold-socket recovery sequence the boot path depends on:
///
/// 1. `list_sessions()` returns `Ok(empty)` (NOT `Err`) on a cold socket, so
///    the boot rehydrate classifies rows as Recover rather than blowing up.
/// 2. `check_pane_dead()` tolerates the cold socket — the dead-pane probe
///    reports "gone".
/// 3. The lazy recreate that `terminal_reattach` performs on the reboot path —
///    `new_session_with_env` under the SAME session id — succeeds, and a fresh
///    bridge attached to it streams live output. That is "the pane comes back".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovers_session_after_server_killed_simulating_reboot() {
    if !tmux_available() {
        eprintln!("reboot recovery test: tmux not on PATH, skipping");
        return;
    }

    let socket = unique_socket();
    let session_id = format!("reboot-{}", std::process::id());
    let mgr = TmuxManager::with_socket(socket.clone());
    let _server = KillServerOnDrop(mgr.clone());

    // Phase 1 — a session is alive before the "reboot".
    mgr.new_session(&session_id, &PathBuf::from("/tmp"), None, Some((80, 24)))
        .expect("new-session (pre-reboot)");
    assert!(
        mgr.list_sessions()
            .expect("list-sessions (pre-reboot)")
            .iter()
            .any(|s| s.id == session_id),
        "session should be live before the simulated reboot"
    );

    // Phase 2 — simulate the OS reboot: the whole tmux server is gone.
    mgr.kill_server().expect("kill_server (simulated reboot)");

    // 2a. list_sessions must return Ok(empty), not Err — the boot path keys
    //     "server gone, fall back to Recover" off an empty list.
    let listed = mgr
        .list_sessions()
        .expect("list-sessions on a cold socket must be Ok, not Err");
    assert!(
        listed.is_empty(),
        "cold socket must report zero live sessions, got {listed:?}"
    );

    // 2b. check_pane_dead on a session that no longer exists must not panic.
    //     The reboot recovery path calls this and treats Err/None as "gone".
    let probe = mgr.check_pane_dead(&session_id);
    assert!(
        probe.is_err() || matches!(probe, Ok(None)),
        "dead-pane probe on a gone session should Err or report None, got {probe:?}"
    );

    // Phase 3 — the lazy recreate `terminal_reattach` does on the reboot path:
    //     re-create the SAME session id (this is what makes the persisted disk
    //     snapshot id still match) and stream a fresh bridge against it. We use
    //     `new_session_with_env` with no extra env, mirroring the production
    //     lazy-create call, then a `respawn_with` to put live output in the
    //     pane (the production path runs the harness `--resume` command here).
    mgr.new_session_with_env(
        &session_id,
        &PathBuf::from("/tmp"),
        None,
        Some((80, 24)),
        &[],
    )
    .expect("lazy recreate under the same session id after reboot");
    assert!(
        mgr.list_sessions()
            .expect("list-sessions (post-recreate)")
            .iter()
            .any(|s| s.id == session_id),
        "recreated session should be live again under the same id"
    );
    // The server is warm again, and that is the case that used to lie: tmux
    // answers a probe for a session that does not exist with exit 0 and an
    // empty expansion. A pane recovered LATER than its neighbours (a project
    // opened hours after boot) must still read as gone, never as running.
    let gone = mgr.check_pane_dead(&format!("{session_id}-never-recreated"));
    assert!(
        gone.is_err(),
        "probe of a missing session on a warm server must Err, got {gone:?}"
    );
    assert!(
        matches!(mgr.check_pane_dead(&session_id), Ok(None)),
        "the recreated session itself must read as running"
    );
    let _ = mgr.apply_server_options();

    let received: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let received_for_sink = received.clone();
    let bridge = attach_via_control(
        &mgr,
        &session_id,
        24,
        Box::new(move |bytes| {
            received_for_sink.lock().unwrap().extend_from_slice(&bytes);
            true
        }),
        Box::new(|_| {}),
    )
    .expect("attach_via_control after reboot recreate");

    mgr.respawn_with(
        &session_id,
        "sh -lc 'printf \"RAUM_REBOOT_RECOVERED\\n\"; sleep 2'",
    )
    .expect("respawn_with (post-reboot resume stand-in)");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        {
            let buf = received.lock().unwrap();
            if String::from_utf8_lossy(&buf).contains("RAUM_REBOOT_RECOVERED") {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "recovered pane never streamed its post-reboot output"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    drop(bridge);
    let _ = mgr.kill_session(&session_id);
}

#[tokio::test]
async fn paste_into_pane_round_trips_payload_with_spaces_and_quotes() {
    if !tmux_available() {
        eprintln!("paste-into-pane test: tmux not on PATH, skipping");
        return;
    }

    let socket = unique_socket();
    let session_id = format!("paste-{}", std::process::id());
    let buffer_name = format!("raum-drop-test-{}", std::process::id());
    let tmp = std::env::temp_dir().join(format!("raum-paste-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&tmp);

    let mgr = TmuxManager::with_socket(socket.clone());
    let _server = KillServerOnDrop(mgr.clone());
    // Run `cat` into a temp file so we can verify the bytes tmux injects hit
    // the pane exactly as delivered. `cat` does not enable bracketed paste,
    // so tmux will *not* wrap the payload in CSI 200/201 here — that's the
    // right behaviour: we're proving `paste_into_pane` delivers the raw
    // bytes when the inner app hasn't opted into bracketed paste.
    mgr.new_session(&session_id, &PathBuf::from("/tmp"), None, Some((80, 24)))
        .expect("new-session");
    mgr.respawn_with(&session_id, &format!("sh -lc 'cat > {}'", tmp.display()))
        .expect("respawn_with");

    // Give `cat` a moment to start reading stdin.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let payload = b"/tmp/hello world.md /tmp/a'b.txt\n";
    mgr.paste_into_pane(&session_id, &buffer_name, payload, true)
        .expect("paste_into_pane");

    // Send Ctrl-D so `cat` flushes and exits, closing the file.
    let _ = Command::new("tmux")
        .args(["-L", &socket, "send-keys", "-t", &session_id, "C-d"])
        .output();

    // Wait for the file to materialise.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut got = Vec::<u8>::new();
    while Instant::now() < deadline {
        if let Ok(bytes) = std::fs::read(&tmp) {
            if bytes.contains(&b'\n') {
                got = bytes;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // The payload should arrive verbatim — no backslash-escaping, no shell
    // quoting, spaces and single-quotes preserved.
    let got_str = String::from_utf8_lossy(&got);
    assert!(
        got_str.contains("/tmp/hello world.md /tmp/a'b.txt"),
        "pasted payload must round-trip verbatim, got: {got_str:?}"
    );

    let _ = std::fs::remove_file(&tmp);
    let _ = mgr.kill_session(&session_id);
}

/// Two panes, one tmux call: each comes back with its own title and rows,
/// and an id that does not exist is absent rather than borrowing another
/// pane's screen.
#[tokio::test]
async fn capture_screens_reads_title_and_rows_for_several_panes() {
    if !tmux_available() {
        eprintln!("capture-screens test: tmux not on PATH, skipping");
        return;
    }

    let socket = unique_socket();
    let a = format!("scr-a-{}", std::process::id());
    let b = format!("scr-b-{}", std::process::id());

    start_server_with_pinned_lifetime(&socket);
    let mgr = TmuxManager::with_socket(socket.clone());
    let _server = KillServerOnDrop(mgr.clone());
    for (id, word) in [(&a, "alpha"), (&b, "bravo")] {
        mgr.new_session(id, &PathBuf::from("/tmp"), None, Some((80, 24)))
            .expect("new-session");
        mgr.respawn_with(
            id,
            &format!("sh -lc \"printf '\\033]2;title-{word}\\007screen-{word}\\n'; sleep 5\""),
        )
        .expect("respawn_with");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;

    let screens = mgr.capture_screens(&[&a, &b]).expect("capture_screens");
    assert_eq!(screens[&a].title, "title-alpha");
    assert!(screens[&a].text.contains("screen-alpha"));
    assert!(!screens[&a].text.contains("screen-bravo"));
    assert_eq!(screens[&b].title, "title-bravo");
    assert!(screens[&b].text.contains("screen-bravo"));

    let partial = mgr
        .capture_screens(&[&a, "no-such-session", &b])
        .expect("capture_screens with a dead id");
    assert!(partial.contains_key(&a));
    assert!(!partial.contains_key("no-such-session"));

    let _ = mgr.kill_session(&a);
    let _ = mgr.kill_session(&b);
}

/// The reboot snapshot of a pane (`capture_normal_buffer`, what the backend
/// writes for natively drawn sessions): its rows CRLF-joined so a terminal
/// returns to column 0 on each, no bare LF, ending in an SGR reset.
#[tokio::test]
async fn capture_normal_buffer_returns_crlf_rows_ending_in_a_reset() {
    if !tmux_available() {
        eprintln!("capture-pane test: tmux not on PATH, skipping");
        return;
    }

    let socket = unique_socket();
    let session_id = format!("cap-{}", std::process::id());

    start_server_with_pinned_lifetime(&socket);
    let mgr = TmuxManager::with_socket(socket.clone());
    let _server = KillServerOnDrop(mgr.clone());
    mgr.new_session(&session_id, &PathBuf::from("/tmp"), None, Some((80, 24)))
        .expect("new-session");
    mgr.respawn_with(
        &session_id,
        "sh -lc \"printf 'raum-capture-marker-0xFEED\\n'; sleep 5\"",
    )
    .expect("respawn_with");

    // Give the process a moment to execute and write output to the pane while
    // it is still alive.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let captured = mgr
        .capture_normal_buffer(&session_id, 10_000)
        .expect("capture_normal_buffer");

    // Non-empty — the shell ran something.
    assert!(
        !captured.is_empty(),
        "captured snapshot should include the echo output"
    );

    // The marker should be present in the captured bytes.
    let captured_str = String::from_utf8_lossy(&captured);
    assert!(
        captured_str.contains("raum-capture-marker-0xFEED"),
        "captured snapshot should contain the echo marker, got: {captured_str:?}"
    );

    // Line terminators must be CRLF so a terminal returns to column 0 on
    // each row.
    assert!(
        captured.windows(2).any(|w| w == b"\r\n"),
        "captured history should use CRLF line endings"
    );
    assert!(
        !captured.windows(2).any(|w| w[0] != b'\r' && w[1] == b'\n'),
        "captured history must not contain bare LFs"
    );
    assert!(captured.ends_with(b"\x1b[0m"), "ends in an SGR reset");

    let _ = mgr.kill_session(&session_id);
}

/// A long scrollback reaches the native terminal's seed and the reboot
/// snapshot whole, oldest row included.
#[tokio::test]
async fn captures_preserve_long_scrollback() {
    if !tmux_available() {
        eprintln!("long capture-pane test: tmux not on PATH, skipping");
        return;
    }

    let socket = unique_socket();
    let session_id = format!("longcap-{}", std::process::id());

    start_server_with_pinned_lifetime(&socket);
    let mgr = TmuxManager::with_socket(socket.clone());
    let _server = KillServerOnDrop(mgr.clone());
    mgr.new_session(&session_id, &PathBuf::from("/tmp"), None, Some((100, 24)))
        .expect("new-session");
    mgr.respawn_with(
        &session_id,
        "sh -c 'i=1; while [ $i -le 5200 ]; do printf \"raum-long-%04d\\n\" \"$i\"; i=$((i + 1)); done; sleep 5'",
    )
    .expect("respawn_with");

    let mut captured = String::new();
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let snapshot = mgr
            .capture_normal_buffer(&session_id, 10_000)
            .expect("capture_normal_buffer");
        captured = String::from_utf8_lossy(&snapshot).into_owned();
        if captured.contains("raum-long-5200") {
            break;
        }
    }

    assert!(
        captured.contains("raum-long-0001"),
        "full snapshot should include the oldest retained marker, got prefix: {:?}",
        captured.chars().take(200).collect::<String>()
    );
    assert!(
        captured.contains("raum-long-5200"),
        "full snapshot should include the newest marker"
    );

    let target = mgr
        .seed_target(&session_id)
        .expect("seed_target")
        .expect("session exists");
    let seed = mgr
        .capture_seed_window(&target.pane_id, 10_000, target.history_size, &[])
        .expect("capture_seed_window");
    let seeded = String::from_utf8_lossy(&seed.content);
    assert!(
        seeded.contains("raum-long-0001\n") && seeded.contains("raum-long-5200\n"),
        "the seed holds the whole scrollback"
    );

    let _ = mgr.kill_session(&session_id);
}

/// A pane inside a full-screen program: the reboot snapshot holds the normal
/// history, never the program's frame; the seed holds both, apart.
#[tokio::test]
async fn captures_separate_normal_history_from_live_alt_screen() {
    if !tmux_available() {
        eprintln!("alt-screen snapshot test: tmux not on PATH, skipping");
        return;
    }

    let socket = unique_socket();
    let session_id = format!("alt-{}", std::process::id());

    start_server_with_pinned_lifetime(&socket);
    let mgr = TmuxManager::with_socket(socket.clone());
    let _server = KillServerOnDrop(mgr.clone());
    mgr.new_session(&session_id, &PathBuf::from("/tmp"), None, Some((80, 24)))
        .expect("new-session");
    // Re-pin after new_session: on some macOS tmux builds a server option
    // set while the session is created can reset server-level defaults
    // including exit-empty. Calling start_server_with_pinned_lifetime again
    // is idempotent (start-server is a no-op on a running server).
    start_server_with_pinned_lifetime(&socket);
    mgr.respawn_with(
        &session_id,
        // Use printf '\033[?1049h' (direct ANSI sequence) instead of `tput smcup`
        // to avoid login-shell profile side-effects and tput/terminfo failures on
        // macOS CI that caused `sh` to exit before `sleep 5`, collapsing the pane.
        "sh -c \"printf 'raum-main-marker\\n'; printf '\\033[?1049h'; printf 'raum-alt-marker\\n'; sleep 5\"",
    )
    .expect("respawn_with");

    tokio::time::sleep(Duration::from_millis(300)).await;

    let snapshot = mgr
        .capture_normal_buffer(&session_id, 10_000)
        .expect("capture_normal_buffer");
    let snapshot = String::from_utf8_lossy(&snapshot);
    assert!(
        snapshot.contains("raum-main-marker"),
        "the snapshot should preserve pre-alt history, got {snapshot:?}"
    );
    assert!(
        !snapshot.contains("raum-alt-marker"),
        "the snapshot must not be overwritten by the visible alt frame, got {snapshot:?}"
    );

    let target = mgr
        .seed_target(&session_id)
        .expect("seed_target")
        .expect("session exists");
    assert!(target.alternate_on);
    let seed = mgr
        .capture_seed_alternate(&target.pane_id, 10_000, target.history_size, &[])
        .expect("capture_seed_alternate");
    let normal = String::from_utf8_lossy(&seed.content);
    let alternate = String::from_utf8_lossy(seed.alternate.as_deref().unwrap_or_default());
    assert!(
        normal.contains("raum-main-marker") && !normal.contains("raum-alt-marker"),
        "the seed's normal buffer is the pre-alt history, got {normal:?}"
    );
    assert!(
        alternate.contains("raum-alt-marker"),
        "the seed's frame is the visible alt frame, got {alternate:?}"
    );

    let _ = mgr.kill_session(&session_id);
}

#[tokio::test]
async fn apply_server_options_keeps_the_inner_alt_screen() {
    if !tmux_available() {
        eprintln!("server options test: tmux not on PATH, skipping");
        return;
    }

    let socket = unique_socket();
    let session_id = format!("opts-{}", std::process::id());

    let mgr = TmuxManager::with_socket(socket.clone());
    let _server = KillServerOnDrop(mgr.clone());
    mgr.new_session(&session_id, &PathBuf::from("/tmp"), None, Some((80, 24)))
        .expect("new-session");
    mgr.apply_server_options().expect("apply_server_options");

    // The inner pane's alt-screen option must stay on so TUIs like Claude
    // Code get a real alt buffer within tmux (the native seed reads it).
    let alt_screen = Command::new("tmux")
        .args(["-L", &socket, "show-options", "-wgv", "alternate-screen"])
        .output()
        .expect("tmux show-options alternate-screen");
    let alt_out = String::from_utf8_lossy(&alt_screen.stdout);
    assert_ne!(
        alt_out.trim(),
        "off",
        "inner-pane alternate-screen must stay on, got {alt_out:?}"
    );

    let _ = mgr.kill_session(&session_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_bridge_streams_every_burst_line_losslessly() {
    if !tmux_available() {
        eprintln!("control bridge burst test: tmux not on PATH, skipping");
        return;
    }

    let socket = unique_socket();
    let session_id = format!("ctl-burst-{}", std::process::id());

    let mgr = TmuxManager::with_socket(socket.clone());
    let _server = KillServerOnDrop(mgr.clone());
    mgr.new_session(&session_id, &PathBuf::from("/tmp"), None, Some((100, 30)))
        .expect("new-session");
    let _ = mgr.apply_server_options();

    let received: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let received_for_sink = received.clone();
    let bridge = attach_via_control(
        &mgr,
        &session_id,
        30,
        Box::new(move |bytes| {
            received_for_sink.lock().unwrap().extend_from_slice(&bytes);
            true
        }),
        Box::new(|_| {}),
    )
    .expect("attach_via_control");

    // `attach_via_control` returns once the client process is spawned, before
    // tmux has attached it. Output printed before the attach is in the
    // pane's history, not in the client's stream: under load the burst
    // below used to start first and its first lines were never sent (a
    // missing prefix, never a gap). Start it once tmux lists the client.
    let attached_by = Instant::now() + Duration::from_secs(10);
    while mgr
        .seed_target(&session_id)
        .ok()
        .flatten()
        .is_none_or(|target| target.control_clients.is_empty())
    {
        assert!(
            Instant::now() < attached_by,
            "the control client never attached"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    const LINES: usize = 2500;
    mgr.respawn_with(
        &session_id,
        "sh -lc 'printf \"RAUM_CTL_START\\n\"; i=0; while [ \"$i\" -lt 2500 ]; do printf \"RAUM_CTL_LINE_%04d abcdefghijklmnopqrstuvwxyz 0123456789\\n\" \"$i\"; i=$((i + 1)); done; printf \"RAUM_CTL_END\\n\"; sleep 2'",
    )
    .expect("respawn_with");

    // The control transport's whole point: the live byte stream itself is
    // lossless. A rendered (attached) client may collapse a rapid 2.5k-line
    // scroll into redraw deltas; here every single marker line must arrive
    // verbatim in the bridge bytes.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        {
            let buf = received.lock().unwrap();
            if buf.windows(12).any(|w| w == b"RAUM_CTL_END") {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "control bridge never delivered the burst end marker"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let text = String::from_utf8_lossy(&received.lock().unwrap()).into_owned();
    let missing: Vec<usize> = (0..LINES)
        .filter(|i| !text.contains(&format!("RAUM_CTL_LINE_{i:04}")))
        .collect();
    // A prefix missing would mean the client was not attached yet when the
    // program started; a gap after a received line would be a loss.
    let prefix = missing.iter().enumerate().all(|(n, &i)| n == i);
    assert!(
        text.contains("RAUM_CTL_START") && missing.is_empty(),
        "control transport must be lossless: start marker {}, {} of {LINES} lines missing \
         (first {:?}, last {:?}, a prefix: {prefix})",
        if text.contains("RAUM_CTL_START") {
            "present"
        } else {
            "missing"
        },
        missing.len(),
        missing.first(),
        missing.last()
    );

    drop(bridge);
    let _ = mgr.kill_session(&session_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_bridge_round_trips_input_and_reports_exit() {
    if !tmux_available() {
        eprintln!("control bridge input test: tmux not on PATH, skipping");
        return;
    }

    let socket = unique_socket();
    let session_id = format!("ctl-io-{}", std::process::id());

    let mgr = TmuxManager::with_socket(socket.clone());
    let _server = KillServerOnDrop(mgr.clone());
    mgr.new_session(&session_id, &PathBuf::from("/tmp"), None, Some((80, 24)))
        .expect("new-session");
    let _ = mgr.apply_server_options();

    let received: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let exited: Arc<Mutex<Option<i32>>> = Arc::new(Mutex::new(None));
    let received_for_sink = received.clone();
    let exited_for_sink = exited.clone();
    let bridge = attach_via_control(
        &mgr,
        &session_id,
        24,
        Box::new(move |bytes| {
            received_for_sink.lock().unwrap().extend_from_slice(&bytes);
            true
        }),
        Box::new(move |code| {
            *exited_for_sink.lock().unwrap() = Some(code);
        }),
    )
    .expect("attach_via_control");

    // A bare `sh -i` gives a predictable reader for typed input.
    mgr.respawn_with(&session_id, "sh -i")
        .expect("respawn_with");
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Keystrokes ride the control client's stdin as `send-keys -H` and the
    // pane's echo + command output must come back through `%output`.
    bridge
        .write_input(b"printf 'RAUM_CTL_INPUT_OK\\n'\n")
        .expect("write_input");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        {
            let buf = received.lock().unwrap();
            let text = String::from_utf8_lossy(&buf);
            if text.contains("RAUM_CTL_INPUT_OK") {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "typed command output never arrived through the control stream"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // Killing the session ends the control client; the waiter must fire the
    // exit sink (the bridge was not silenced).
    let _ = mgr.kill_session(&session_id);
    let deadline = Instant::now() + Duration::from_secs(3);
    while exited.lock().unwrap().is_none() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        exited.lock().unwrap().is_some(),
        "exit sink should fire when the tmux session dies"
    );

    drop(bridge);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_bridge_initial_sync_paints_preexisting_content() {
    if !tmux_available() {
        eprintln!("control bridge sync test: tmux not on PATH, skipping");
        return;
    }

    let socket = unique_socket();
    let session_id = format!("ctl-sync-{}", std::process::id());

    let mgr = TmuxManager::with_socket(socket.clone());
    let _server = KillServerOnDrop(mgr.clone());
    mgr.new_session(&session_id, &PathBuf::from("/tmp"), None, Some((80, 24)))
        .expect("new-session");
    let _ = mgr.apply_server_options();

    // Write content into the pane BEFORE any client attaches — this is the
    // app-restart scenario where the session survived but raum was down.
    mgr.respawn_with(
        &session_id,
        "sh -lc 'printf \"RAUM_PRE_ATTACH_CONTENT\\n\"; sleep 5'",
    )
    .expect("respawn_with");
    tokio::time::sleep(Duration::from_millis(400)).await;

    let received: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let received_for_sink = received.clone();
    let bridge = attach_via_control(
        &mgr,
        &session_id,
        24,
        Box::new(move |bytes| {
            received_for_sink.lock().unwrap().extend_from_slice(&bytes);
            true
        }),
        Box::new(|_| {}),
    )
    .expect("attach_via_control");

    // Control attach produces no rendered repaint; the bridge's in-band
    // capture replay must deliver the pre-attach content as the first
    // frame — without it a reattached pane would sit black until the next
    // live output, which is exactly the bug this transport removes.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        {
            let buf = received.lock().unwrap();
            let text = String::from_utf8_lossy(&buf);
            if text.contains("RAUM_PRE_ATTACH_CONTENT") {
                // The replay also restores the cursor with a CUP sequence.
                assert!(
                    text.contains("\u{1b}["),
                    "replay should carry escape sequences (cursor/mode restore): {text:?}"
                );
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "in-band sync never painted the pre-attach content"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    drop(bridge);
    let _ = mgr.kill_session(&session_id);
}

/// `pane_launch` tells the placeholder from a launched program, alive or
/// dead — what a retry of an unconfirmed harness launch reads before it
/// launches anything (review 9: never a second harness over the first).
#[tokio::test]
async fn pane_launch_tells_the_placeholder_from_a_launched_program() {
    if !tmux_available() {
        eprintln!("recovery test: tmux not on PATH, skipping");
        return;
    }
    let socket = unique_socket();
    start_server_with_pinned_lifetime(&socket);
    let mgr = TmuxManager::with_socket(socket.clone());
    let _server = KillServerOnDrop(TmuxManager::with_socket(socket));
    mgr.new_session(
        "launch",
        &PathBuf::from("/tmp"),
        Some("placeholder"),
        Some((80, 24)),
    )
    .expect("new_session");
    let placeholder = mgr.pane_launch("launch").expect("pane_launch");
    assert!(placeholder.is_placeholder(), "{placeholder:?}");
    assert!(!placeholder.dead);

    mgr.respawn_with("launch", "sleep 30").expect("respawn");
    let launched = mgr.pane_launch("launch").expect("pane_launch");
    assert!(!launched.is_placeholder(), "{launched:?}");
    assert!(!launched.dead);
    assert!(launched.start_command.contains("sleep 30"), "{launched:?}");

    mgr.respawn_with("launch", "exit 3").expect("respawn");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let exited = mgr.pane_launch("launch").expect("pane_launch");
        if exited.dead {
            assert!(!exited.is_placeholder());
            break;
        }
        assert!(Instant::now() < deadline, "never exited");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(mgr.pane_launch("no-such-session").is_err());
}
