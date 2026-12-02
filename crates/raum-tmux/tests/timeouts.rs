//! A tmux that never answers: every call raum makes is killed at its budget
//! and answered with `TmuxError::Timeout` — never read as "no server" or
//! "session gone" — and a control-mode attach that never syncs is killed and
//! reported as an exit. The fake `tmux` is a script that sleeps; the budgets
//! are shrunk so the whole file runs in a few seconds.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use raum_tmux::{TmuxError, TmuxManager, TmuxTimeouts, attach_via_control};

const BUDGET: Duration = Duration::from_millis(250);

/// A directory holding an executable `tmux` that hangs on every call.
fn hanging_tmux() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("tmux");
    std::fs::write(&path, "#!/bin/sh\nexec sleep 30\n").expect("script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    (dir, path)
}

fn manager(binary: &Path) -> TmuxManager {
    let mut mgr = TmuxManager::with_socket("raum-timeout-test").with_timeouts(TmuxTimeouts {
        call: BUDGET,
        server: BUDGET,
        capture: BUDGET,
        deep_capture: BUDGET,
        attach: BUDGET,
    });
    mgr.binary = binary.to_path_buf();
    mgr
}

/// Ran out of time — killed promptly, not waited out (the fake sleeps 30 s).
fn assert_timed_out<T: std::fmt::Debug>(
    what: &str,
    started: Instant,
    result: Result<T, TmuxError>,
) {
    let error = result.expect_err(what);
    assert!(error.is_timeout(), "{what}: {error}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{what}: took {:?}",
        started.elapsed()
    );
}

#[test]
fn every_kind_of_call_times_out_and_none_reads_as_gone() {
    let (_dir, tmux) = hanging_tmux();
    let mgr = manager(&tmux);

    let t = Instant::now();
    // Not `Ok(empty)`: a hung server is not a cold one.
    assert_timed_out("list_sessions", t, mgr.list_sessions());
    let t = Instant::now();
    assert_timed_out("check_pane_dead", t, mgr.check_pane_dead("raum-x"));
    let t = Instant::now();
    // The cached listing times out once; no per-session fallback after it.
    assert_timed_out(
        "check_pane_dead_polled",
        t,
        mgr.check_pane_dead_polled("raum-x"),
    );
    let t = Instant::now();
    assert_timed_out("has_session", t, mgr.has_session("raum-x"));
    let t = Instant::now();
    assert_timed_out("seed_target", t, mgr.seed_target("raum-x"));
    let t = Instant::now();
    assert_timed_out("kill_session", t, mgr.kill_session("raum-x"));
    let t = Instant::now();
    assert_timed_out("resize", t, mgr.resize("raum-x", 80, 24));
    let t = Instant::now();
    assert_timed_out(
        "capture_normal_buffer",
        t,
        mgr.capture_normal_buffer("raum-x", 10_000),
    );
    let t = Instant::now();
    assert_timed_out(
        "capture_pane_text_tail",
        t,
        mgr.capture_pane_text_tail("raum-x", None),
    );
    let t = Instant::now();
    assert_timed_out(
        "paste_into_pane",
        t,
        mgr.paste_into_pane("raum-x", "raum-buf", b"hello", true),
    );
    let t = Instant::now();
    assert_timed_out(
        "new_session",
        t,
        mgr.new_session("raum-x", Path::new("/tmp"), None, Some((80, 24))),
    );
    let t = Instant::now();
    assert_timed_out("kill_server", t, mgr.kill_server());
}

/// The disclaimed birth (`start-server` through `posix_spawn`) is bounded
/// too: a server that never comes up costs its budget, then `new-session`
/// its own.
#[test]
fn a_hung_disclaimed_server_birth_is_bounded() {
    let (_dir, tmux) = hanging_tmux();
    let mgr = manager(&tmux);
    mgr.set_disclaim_tcc(true);
    let t = Instant::now();
    assert_timed_out(
        "new_session (disclaimed birth)",
        t,
        mgr.new_session("raum-x", Path::new("/tmp"), None, Some((80, 24))),
    );
}

/// A control client that never finishes its attach is killed and its exit
/// reported (the app shows a lost connection and tries again) instead of a
/// bridge that never delivers.
#[test]
fn a_hung_control_attach_is_killed_and_reported() {
    let (_dir, tmux) = hanging_tmux();
    let mgr = manager(&tmux);
    let (exited_tx, exited_rx) = mpsc::channel();
    let started = Instant::now();
    let bridge = attach_via_control(
        &mgr,
        "raum-x",
        24,
        Box::new(|_| true),
        Box::new(move |code| {
            let _ = exited_tx.send(code);
        }),
    )
    .expect("the client starts");
    exited_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the hung attach is reported as an exit");
    assert!(started.elapsed() >= BUDGET, "not before its budget");
    drop(bridge);
}

/// A manager whose attach budget is long, so a test sees what the write
/// budget does to a client that never reads its stdin.
fn patient_attach(binary: &Path) -> TmuxManager {
    let mut mgr = manager(binary);
    mgr.timeouts.attach = Duration::from_secs(30);
    mgr
}

/// More input than the stdin pipe holds (each byte is three on the wire).
fn flood() -> Vec<u8> {
    vec![b'x'; 256 * 1024]
}

/// tmux stops reading a client's stdin (review 9, A2): a write gives up at
/// its budget instead of blocking for good, and the client is killed — its
/// exit is reported, so the pane reconnects — since a half-written command
/// would garble every later one.
#[test]
fn a_write_tmux_never_takes_times_out_and_drops_the_client() {
    let (_dir, tmux) = hanging_tmux();
    let mgr = patient_attach(&tmux);
    let (exited_tx, exited_rx) = mpsc::channel();
    let bridge = attach_via_control(
        &mgr,
        "raum-x",
        24,
        Box::new(|_| true),
        Box::new(move |code| {
            let _ = exited_tx.send(code);
        }),
    )
    .expect("the client starts");
    let started = Instant::now();
    let error = bridge.write_input(&flood()).expect_err("never drained");
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut, "{error}");
    assert!(started.elapsed() < Duration::from_secs(5), "bounded");
    exited_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the dropped client is reported");
    // Later writes fail at once (the client is gone), never block.
    let started = Instant::now();
    assert!(bridge.write_input(b"y").is_err());
    assert!(bridge.resize_window(80, 24).is_err());
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// Shutting a bridge down while a write is stuck in it does not wait for
/// the write: it kills the client, which ends the write too (review 9, A2:
/// a close, and the registry lock around a reattach, never wait on tmux).
#[test]
fn shutdown_does_not_wait_for_a_stuck_write() {
    let (_dir, tmux) = hanging_tmux();
    let mut mgr = patient_attach(&tmux);
    mgr.timeouts.call = Duration::from_secs(30);
    let bridge = attach_via_control(&mgr, "raum-x", 24, Box::new(|_| true), Box::new(|_| {}))
        .expect("the client starts");
    let writer = {
        let bridge = bridge.clone();
        std::thread::spawn(move || bridge.write_input(&flood()))
    };
    // Let the writer fill the pipe and wait for room, holding stdin.
    std::thread::sleep(Duration::from_millis(300));
    let started = Instant::now();
    bridge.shutdown_silent();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "shutdown waited {:?}",
        started.elapsed()
    );
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(writer.join().expect("writer"));
    });
    let written = done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the stuck write ends once the client is killed");
    assert!(written.is_err());
}

/// Pane-death monitors polling a tmux that does not answer (review 9, A4):
/// one listing waits out the budget and the others share its answer instead
/// of each spending their own budget in a row; for a moment afterwards every
/// poll answers from memory. None reads as "gone".
#[test]
fn pane_death_polls_do_not_queue_timeouts() {
    let (_dir, tmux) = hanging_tmux();
    let mgr = std::sync::Arc::new(manager(&tmux));
    let started = Instant::now();
    let polls: Vec<_> = (0..6)
        .map(|i| {
            let mgr = mgr.clone();
            std::thread::spawn(move || mgr.check_pane_dead_polled(&format!("raum-{i}")))
        })
        .collect();
    for poll in polls {
        let answer = poll.join().expect("poll thread");
        assert!(matches!(answer, Err(ref e) if e.is_timeout()), "{answer:?}");
    }
    assert!(
        started.elapsed() < BUDGET * 3,
        "the polls queued: {:?}",
        started.elapsed()
    );
    let again = Instant::now();
    assert!(
        mgr.check_pane_dead_polled("raum-0")
            .is_err_and(|e| e.is_timeout())
    );
    assert!(again.elapsed() < BUDGET / 2, "answered from memory");
}
