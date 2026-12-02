//! Integration test: `send_literal` types its text as keystrokes exactly as
//! given — tmux key names (`Enter`) stay words, `;` survives (tmux reads an
//! argument ending in `;` as a command separator), and nothing is submitted.
//! raum types the `!` of a harness's shell escape this way.

use std::path::PathBuf;
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use raum_tmux::TmuxManager;

fn tmux_available() -> bool {
    Command::new("tmux")
        .arg("-V")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn unique_socket() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("raum-literal-{}-{}", std::process::id(), nanos)
}

/// Kills the test's server however the test ends.
struct KillServerOnDrop(TmuxManager);

impl Drop for KillServerOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill_server();
    }
}

#[test]
fn send_literal_types_key_names_and_semicolons_as_text() {
    if !tmux_available() {
        eprintln!("send_literal test: tmux not on PATH, skipping");
        return;
    }

    let socket = unique_socket();
    let session_id = format!("lit-{}", std::process::id());
    let mgr = TmuxManager::with_socket(socket);
    let _server = KillServerOnDrop(mgr.clone());

    // `cat` echoes what it is typed, and a line only once Enter is pressed:
    // without one, the typed text is the pane's only content.
    mgr.new_session(
        &session_id,
        &PathBuf::from("/tmp"),
        Some("cat"),
        Some((80, 10)),
    )
    .expect("new-session");

    mgr.send_literal(&session_id, "!").expect("send !");
    mgr.send_literal(&session_id, r"Enter ls; pwd;; echo a\;")
        .expect("send text");

    let want = r"!Enter ls; pwd;; echo a\;";
    let mut screen = String::new();
    for _ in 0..40 {
        sleep(Duration::from_millis(50));
        screen = mgr
            .capture_pane_text_tail(&session_id, None)
            .expect("capture")
            .normal;
        if screen.contains(want) {
            let rows: Vec<&str> = screen.lines().filter(|r| !r.trim().is_empty()).collect();
            assert_eq!(rows, [want], "typed, not submitted: {screen:?}");
            return;
        }
    }
    panic!("typed text never appeared as given; screen:\n{screen}");
}
