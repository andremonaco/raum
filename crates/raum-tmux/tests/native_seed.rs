//! Integration tests for the captures behind the native grid's history
//! (`src-tauri/src/native_term.rs`, `native/PLAN.md` waves 5 and 6): the
//! seed's pause → capture + continue cut against a live control-mode bridge,
//! the seed target lookup, the seed of a pane on the alternate screen, the
//! normal-buffer capture reboot snapshots use, and the bounded plain-text
//! capture the search greps.
//!
//! Each test runs its own tmux server on a unique socket (never `raum` or
//! `raum-dev`) and skips when `tmux` is not on `$PATH`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use raum_tmux::manager::{PaneModes, PaneSeed};
use raum_tmux::{TmuxManager, attach_via_control};

fn tmux_available() -> bool {
    Command::new("tmux")
        .arg("-V")
        .output()
        .is_ok_and(|o| o.status.success())
}

static SOCKET_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_socket() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = SOCKET_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("raum-seed-test-{}-{}-{}", std::process::id(), nanos, seq)
}

/// Kills the test's server however the test ends.
struct Server(TmuxManager);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill_server();
    }
}

/// A session running `program`. `new_session` starts a placeholder; the
/// real process comes in with `respawn-pane`, as raum launches harnesses.
fn session_running(mgr: &TmuxManager, id: &str, program: &str, size: (u32, u32)) {
    mgr.new_session(id, &PathBuf::from("/tmp"), Some("placeholder"), Some(size))
        .expect("new-session");
    mgr.respawn_with(id, program).expect("respawn-pane");
}

/// Every `tick<N>` number in `bytes`, in order.
fn ticks(bytes: &[u8]) -> Vec<u64> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = Vec::new();
    let mut rest = text.as_ref();
    while let Some(i) = rest.find("tick") {
        rest = &rest[i + 4..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(n) = digits.parse() {
            out.push(n);
        }
    }
    out
}

/// The lines on both sides of a cut, joined as the terminal joins them: the
/// capture's rows, then `after` (the stream after the mark) up to its last
/// line break, without CRs, from the first `tick` line on. tmux cuts
/// wherever its last read of the pane ended, and that is often inside a line
/// (`tick` | `104675`, `tick1006` | `76`): a program printing faster than
/// tmux reads blocks mid-write on a full pty. The capture's last row, where
/// the cursor is, then holds only the start of a line whose rest opens the
/// stream, so neither side can be read on its own. A line may end in more
/// than one CR: when the full pty takes the CR of a translated LF but not
/// the LF, macOS writes the CR again with it (`tick40005\r\r\n`), which a
/// terminal shows as one line break.
fn lines_across_the_cut(seed: &PaneSeed, after: &[u8]) -> Vec<String> {
    assert_eq!(
        seed.modes.cursor_y + 1,
        seed.modes.height,
        "the output scrolls: the cursor is on the capture's last row"
    );
    let rows = seed.content.strip_suffix(b"\n").unwrap_or(&seed.content);
    let whole = after.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    String::from_utf8_lossy(&[rows, &after[..whole]].concat())
        .split_terminator('\n')
        .map(|line| line.trim_end_matches('\r').to_string())
        .skip_while(|line| !line.starts_with("tick"))
        .collect()
}

/// Whether `lines` are `tick<N>`, `tick<N+1>`, … byte for byte, from the
/// first one's N: an exact cut reads so, and a line lost or sent twice at
/// the seam, or a split line's start sent again, does not. The error names
/// the first line out of place.
fn consecutive(lines: &[String]) -> Result<(), String> {
    let first: u64 = lines
        .first()
        .and_then(|line| line.strip_prefix("tick")?.parse().ok())
        .ok_or_else(|| format!("no tick to start from: {:?}", lines.first()))?;
    for (n, line) in (first..).zip(lines) {
        let want = format!("tick{n}");
        if *line != want {
            return Err(format!("{line:?} where {want:?} belongs"));
        }
    }
    Ok(())
}

/// The bytes on either side of a cut, for a failure message.
fn around_the_cut(seed: &PaneSeed, after: &[u8]) -> String {
    let rows = seed.content.strip_suffix(b"\n").unwrap_or(&seed.content);
    format!(
        "the capture ends {:?}, the stream after it starts {:?}",
        String::from_utf8_lossy(&rows[rows.len().saturating_sub(32)..]),
        String::from_utf8_lossy(&after[..after.len().min(32)])
    )
}

/// The seam check on cuts made by hand, on a 3-row screen with the cursor
/// on its last row: cuts between two lines, inside the word, inside the
/// number, before the CR and between CR and LF each read as the lines they
/// split, and so does a CR the pty wrote twice. A line lost or sent twice at
/// the seam, a split line's start sent again, or a line break sent twice
/// does not.
#[test]
fn reading_across_a_cut_joins_a_split_line_and_catches_an_inexact_cut() {
    let read = |rows: &str, after: &str| {
        let seed = PaneSeed {
            modes: PaneModes {
                cursor_y: 2,
                height: 3,
                ..PaneModes::default()
            },
            content: rows.as_bytes().to_vec(),
            ..PaneSeed::default()
        };
        consecutive(&lines_across_the_cut(&seed, after.as_bytes()))
    };
    // A capture's rows end in LF, the stream's lines in CRLF.
    for (rows, after) in [
        ("tick7\ntick8\n\n", "tick9\r\ntick10\r\n"),
        ("tick7\ntick8\nt\n", "ick9\r\ntick10\r\n"),
        ("tick8\ntick9\ntick1\n", "0\r\ntick11\r\n"),
        ("tick7\ntick8\ntick9\n", "\r\ntick10\r\n"),
        ("tick7\ntick8\ntick9\n", "\ntick10\r\ntick1"),
        ("tick7\ntick8\n\n", "tick9\r\ntick10\r\r\ntick11\r\n"),
    ] {
        assert_eq!(read(rows, after), Ok(()), "{rows:?} | {after:?}");
    }
    for (rows, after) in [
        ("tick7\ntick8\n\n", "tick10\r\ntick11\r\n"),
        ("tick7\ntick8\n\n", "tick8\r\ntick9\r\n"),
        ("tick7\ntick8\nti\n", "tick9\r\ntick10\r\n"),
        ("tick7\ntick8\ntick9\n", "\r\n\r\ntick10\r\n"),
    ] {
        assert!(read(rows, after).is_err(), "{rows:?} | {after:?}");
    }
}

fn wait_until(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The seed's guarantee: with the session's control clients paused, one
/// command list that captures and continues them cuts their stream exactly.
/// A program printing a numbered line every few ms is captured up to line K;
/// the first line the bridge streams after the cut is K+1 — nothing the
/// capture holds is sent again, nothing after it is lost.
#[test]
fn a_paused_capture_cuts_the_bridge_stream_exactly() {
    if !tmux_available() {
        eprintln!("native seed test: tmux not on PATH, skipping");
        return;
    }
    let server = Server(TmuxManager::with_socket(unique_socket()));
    let mgr = &server.0;
    let session = "seed-cut";
    session_running(
        mgr,
        session,
        "sh -c 'i=0; while :; do i=$((i+1)); printf \"tick%d\\n\" $i; sleep 0.003; done'",
        (60, 12),
    );

    let received: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = received.clone();
    let bridge = attach_via_control(
        mgr,
        session,
        12,
        Box::new(move |bytes| {
            sink.lock().expect("sink").extend_from_slice(&bytes);
            true
        }),
        Box::new(|_| {}),
    )
    .expect("attach_via_control");
    wait_until("live output", Duration::from_secs(5), || {
        ticks(&received.lock().expect("buf")).len() > 20
    });

    for round in 0..3 {
        let target = mgr
            .seed_target(session)
            .expect("seed_target")
            .expect("session exists");
        assert!(target.pane_id.starts_with('%'));
        assert_eq!((target.width, target.height), (60, 12));
        assert_eq!(
            target.control_clients.len(),
            1,
            "the bridge is one control client"
        );

        mgr.pause_control_clients(&target.pane_id, &target.control_clients)
            .expect("pause");
        // What was already on its way through the reader and coalescer.
        std::thread::sleep(Duration::from_millis(150));
        let mark = received.lock().expect("buf").len();
        let seed = mgr
            .capture_seed(&target.pane_id, 1_000, &target.control_clients)
            .expect("capture_seed");
        assert!(!seed.modes.alternate_on);
        assert_eq!((seed.modes.width, seed.modes.height), (60, 12));

        wait_until("output after the cut", Duration::from_secs(5), || {
            ticks(&received.lock().expect("buf")[mark..]).len() > 5
        });
        let after = received.lock().expect("buf")[mark..].to_vec();
        let across = consecutive(&lines_across_the_cut(&seed, &after));
        assert!(
            across.is_ok(),
            "round {round}: the stream must resume exactly where the capture ends, \
             with no gaps after: {across:?}; {}",
            around_the_cut(&seed, &after)
        );
    }

    drop(bridge);
}

/// The lookup reports a gone session as `None` (not an error), and lists the
/// control clients — none for a session nothing is attached to.
#[test]
fn seed_target_reports_missing_sessions_and_attached_clients() {
    if !tmux_available() {
        eprintln!("native seed test: tmux not on PATH, skipping");
        return;
    }
    let server = Server(TmuxManager::with_socket(unique_socket()));
    let mgr = &server.0;
    // Cold server: no session, no error.
    assert_eq!(mgr.seed_target("nope").expect("cold lookup"), None);
    assert!(!mgr.has_session("nope").expect("cold has_session"));

    session_running(mgr, "seed-lookup", "sleep 30", (80, 20));
    assert!(mgr.has_session("seed-lookup").expect("has_session"));
    assert_eq!(mgr.seed_target("nope").expect("warm lookup"), None);
    let target = mgr
        .seed_target("seed-lookup")
        .expect("lookup")
        .expect("session exists");
    assert_eq!((target.width, target.height), (80, 20));
    assert!(target.control_clients.is_empty());
    // Resuming no clients is a no-op.
    mgr.resume_control_clients(&target.pane_id, &[])
        .expect("no clients, nothing to do");
}

/// What a seed carries: the history above the screen and every screen row,
/// as `-e -J` rows, plus the modes it restores.
#[test]
fn capture_seed_holds_history_and_screen_and_reads_modes() {
    if !tmux_available() {
        eprintln!("native seed test: tmux not on PATH, skipping");
        return;
    }
    let server = Server(TmuxManager::with_socket(unique_socket()));
    let mgr = &server.0;
    session_running(
        mgr,
        "seed-content",
        "sh -c 'for i in $(seq 1 40); do echo line$i; done; \
         printf \"\\033[?2004h\\033[31mred\\033[0m\"; sleep 30'",
        (40, 10),
    );
    wait_until("the program's output", Duration::from_secs(5), || {
        mgr.capture_visible_text("seed-content")
            .is_ok_and(|text| text.contains("red"))
    });
    let target = mgr
        .seed_target("seed-content")
        .expect("lookup")
        .expect("session exists");
    let seed = mgr
        .capture_seed(&target.pane_id, 1_000, &[])
        .expect("capture_seed");
    let text = String::from_utf8_lossy(&seed.content);
    assert!(
        text.starts_with("line1\n"),
        "history from its start: {text:?}"
    );
    assert!(text.contains("line40\n"));
    assert!(
        text.contains("\u{1b}[31mred"),
        "escape-preserving: {text:?}"
    );
    // History (31 lines scrolled off a 10-row screen) + every screen row.
    assert_eq!(text.matches('\n').count(), 31 + 10, "{text:?}");
    assert!(seed.modes.bracketed_paste);
    assert_eq!((seed.modes.cursor_x, seed.modes.cursor_y), (3, 9));
    assert_eq!((seed.modes.width, seed.modes.height), (40, 10));
}

/// The reboot snapshot of a pane: history and normal screen, CRLF-joined and
/// ending in an SGR reset — and, while a full-screen program runs, the
/// normal buffer underneath it rather than its frame.
#[test]
fn capture_normal_buffer_is_replayable_and_skips_the_alternate_frame() {
    if !tmux_available() {
        eprintln!("native seed test: tmux not on PATH, skipping");
        return;
    }
    let server = Server(TmuxManager::with_socket(unique_socket()));
    let mgr = &server.0;
    session_running(
        mgr,
        "snap-normal",
        "sh -c 'for i in $(seq 1 30); do echo hist$i; done; sleep 30'",
        (40, 10),
    );
    session_running(
        mgr,
        "snap-alt",
        "sh -c 'for i in $(seq 1 30); do echo hist$i; done; \
         printf \"\\033[?1049h\"; echo ALTFRAME; sleep 30'",
        (40, 10),
    );
    wait_until("both programs' output", Duration::from_secs(5), || {
        mgr.capture_visible_text("snap-normal")
            .is_ok_and(|t| t.contains("hist30"))
            && mgr
                .capture_visible_text("snap-alt")
                .is_ok_and(|t| t.contains("ALTFRAME"))
    });

    for session in ["snap-normal", "snap-alt"] {
        let bytes = mgr.capture_normal_buffer(session, 1_000).expect("capture");
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.starts_with("hist1\r\n"), "{session}: {text:?}");
        assert!(text.contains("hist30\r\n"), "{session}: {text:?}");
        assert!(text.ends_with("\u{1b}[0m"), "{session}: {text:?}");
        assert!(!text.contains("ALTFRAME"), "{session}: {text:?}");
        assert!(
            !text.replace("\r\n", "").contains('\n'),
            "{session}: every row break is CRLF: {text:?}"
        );
    }
    // A bounded capture keeps only the newest history.
    let bounded = mgr
        .capture_normal_buffer("snap-normal", 5)
        .expect("bounded");
    let text = String::from_utf8_lossy(&bounded);
    assert!(
        !text.contains("hist1\r\n") && text.contains("hist30"),
        "{text:?}"
    );
}

/// A pane on the alternate screen (a shell inside vim or less): one command
/// list yields the normal buffer — the history and the normal screen tmux
/// saved when the program switched — apart from the program's frame, and
/// the cursor the normal screen had then.
#[test]
fn capture_seed_alternate_separates_the_normal_buffer_from_the_frame() {
    if !tmux_available() {
        eprintln!("native seed test: tmux not on PATH, skipping");
        return;
    }
    let server = Server(TmuxManager::with_socket(unique_socket()));
    let mgr = &server.0;
    session_running(
        mgr,
        "seed-alt",
        "sh -c 'for i in $(seq 1 30); do echo hist$i; done; printf \"prompt> vim\"; \
         printf \"\\033[?1049h\\033[HALTFRAME\\033[3;5H\"; sleep 30'",
        (40, 10),
    );
    // No history at all: `-E -1` must not be asked for.
    session_running(
        mgr,
        "seed-alt-fresh",
        "sh -c 'printf \"short\"; printf \"\\033[?1049h\\033[HFRESHFRAME\"; sleep 30'",
        (40, 10),
    );
    wait_until("both frames", Duration::from_secs(5), || {
        mgr.capture_visible_text("seed-alt")
            .is_ok_and(|t| t.contains("ALTFRAME"))
            && mgr
                .capture_visible_text("seed-alt-fresh")
                .is_ok_and(|t| t.contains("FRESHFRAME"))
    });

    let target = mgr
        .seed_target("seed-alt")
        .expect("lookup")
        .expect("session exists");
    assert!(target.alternate_on);
    // 30 lines and the prompt row on a 10-row screen.
    assert_eq!(target.history_size, 21);
    let seed = mgr
        .capture_seed_alternate(&target.pane_id, 1_000, target.history_size, &[])
        .expect("capture_seed_alternate");
    assert!(seed.modes.alternate_on);
    assert_eq!((seed.modes.cursor_x, seed.modes.cursor_y), (4, 2));
    assert_eq!(seed.modes.alternate_saved_cursor, Some((11, 9)));
    let normal = String::from_utf8_lossy(&seed.content);
    assert!(normal.starts_with("hist1\n"), "{normal:?}");
    assert!(normal.contains("hist30\nprompt> vim\n"), "{normal:?}");
    assert!(!normal.contains("ALTFRAME"), "{normal:?}");
    assert_eq!(normal.matches('\n').count(), 21 + 10, "{normal:?}");
    let frame = String::from_utf8_lossy(seed.alternate.as_deref().expect("frame"));
    assert!(frame.starts_with("ALTFRAME"), "{frame:?}");
    assert!(!frame.contains("hist"), "{frame:?}");
    assert_eq!(frame.matches('\n').count(), 10, "{frame:?}");
    // A bounded history keeps the newest rows.
    let bounded = mgr
        .capture_seed_alternate(&target.pane_id, 5, target.history_size, &[])
        .expect("bounded");
    let normal = String::from_utf8_lossy(&bounded.content);
    assert!(normal.starts_with("hist17\n"), "{normal:?}");

    let fresh = mgr
        .seed_target("seed-alt-fresh")
        .expect("lookup")
        .expect("session exists");
    assert_eq!(fresh.history_size, 0);
    let seed = mgr
        .capture_seed_alternate(&fresh.pane_id, 1_000, 0, &[])
        .expect("capture_seed_alternate");
    let normal = String::from_utf8_lossy(&seed.content);
    assert!(normal.starts_with("short\n"), "{normal:?}");
    assert!(!normal.contains("FRESHFRAME"), "{normal:?}");
    assert_eq!(seed.modes.alternate_saved_cursor, Some((5, 0)));

    // A pane on its normal screen answers with modes saying so (the caller
    // then seeds it the normal way) and no error.
    session_running(mgr, "seed-normal", "sh -c 'echo plain; sleep 30'", (40, 10));
    wait_until("plain output", Duration::from_secs(5), || {
        mgr.capture_visible_text("seed-normal")
            .is_ok_and(|t| t.contains("plain"))
    });
    let plain = mgr
        .seed_target("seed-normal")
        .expect("lookup")
        .expect("session exists");
    let seed = mgr
        .capture_seed_alternate(&plain.pane_id, 1_000, plain.history_size, &[])
        .expect("capture_seed_alternate on the normal screen");
    assert!(!seed.modes.alternate_on);
}

/// The search's capture: bounded to the newest history rows, with the row
/// each capture starts at in the whole history, so a match's row is the
/// same bounded or not.
#[test]
fn capture_pane_text_tail_bounds_the_history_and_keeps_row_numbers() {
    if !tmux_available() {
        eprintln!("native seed test: tmux not on PATH, skipping");
        return;
    }
    let server = Server(TmuxManager::with_socket(unique_socket()));
    let mgr = &server.0;
    session_running(
        mgr,
        "text-tail",
        "sh -c 'for i in $(seq 1 50); do echo row$i; done; sleep 30'",
        (40, 10),
    );
    session_running(
        mgr,
        "text-tail-alt",
        "sh -c 'for i in $(seq 1 50); do echo row$i; done; \
         printf \"\\033[?1049h\\033[HFRAME\"; sleep 30'",
        (40, 10),
    );
    wait_until("both panes' output", Duration::from_secs(5), || {
        mgr.capture_visible_text("text-tail")
            .is_ok_and(|t| t.contains("row50"))
            && mgr
                .capture_visible_text("text-tail-alt")
                .is_ok_and(|t| t.contains("FRAME"))
    });

    let full = mgr.capture_pane_text_tail("text-tail", None).expect("full");
    assert_eq!(full.alternate, None);
    assert_eq!(full.normal_first_row, 0);
    let full_rows: Vec<&str> = full.normal.lines().collect();
    // 50 lines and the empty row the cursor sits on: 41 history + 10 screen.
    assert_eq!(full_rows.len(), 51, "{:?}", full.normal);

    let tail = mgr
        .capture_pane_text_tail("text-tail", Some(5))
        .expect("tail");
    let tail_rows: Vec<&str> = tail.normal.lines().collect();
    assert_eq!(tail_rows.len(), 5 + 10);
    assert_eq!(tail.normal_first_row, 41 - 5);
    for (i, row) in tail_rows.iter().enumerate() {
        assert_eq!(*row, full_rows[tail.normal_first_row + i], "row {i}");
    }
    // More than there is: everything, from the first row.
    let all = mgr
        .capture_pane_text_tail("text-tail", Some(10_000))
        .expect("all");
    assert_eq!(
        (all.normal.as_str(), all.normal_first_row),
        (full.normal.as_str(), 0)
    );
    // Screen only.
    let screen = mgr
        .capture_pane_text_tail("text-tail", Some(0))
        .expect("screen");
    assert_eq!(screen.normal.lines().count(), 10);

    // On the alternate screen the bound applies to the active capture
    // (history + frame); the saved normal screen is whole.
    let alt = mgr
        .capture_pane_text_tail("text-tail-alt", Some(5))
        .expect("alt");
    let active = alt.alternate.as_deref().expect("alternate");
    assert_eq!(active.lines().count(), 5 + 10, "{active:?}");
    assert!(active.contains("FRAME"), "{active:?}");
    assert_eq!(alt.alternate_first_row, 41 - 5);
    assert_eq!(alt.normal_first_row, 0);
    assert!(alt.normal.contains("row50"), "{:?}", alt.normal);
}

/// The cut without a quiet period: after pausing, the bridge reports when
/// every byte tmux sent before its `%pause` has been delivered; the mark
/// taken then is exact. A producer printing as fast as it can (no gaps a
/// quiet wait could rely on) is cut several times; each time the stream
/// resumes exactly where the capture ends, often inside a line
/// ([`lines_across_the_cut`]).
#[test]
fn the_pause_fence_marks_the_end_of_what_was_sent() {
    if !tmux_available() {
        eprintln!("native seed test: tmux not on PATH, skipping");
        return;
    }
    let server = Server(TmuxManager::with_socket(unique_socket()));
    let mgr = &server.0;
    let session = "seed-fence";
    session_running(
        mgr,
        session,
        "sh -c 'i=0; while :; do i=$((i+1)); printf \"tick%d\\n\" $i; done'",
        (60, 12),
    );
    let received: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = received.clone();
    let bridge = attach_via_control(
        mgr,
        session,
        12,
        Box::new(move |bytes| {
            sink.lock().expect("sink").extend_from_slice(&bytes);
            true
        }),
        Box::new(|_| {}),
    )
    .expect("attach_via_control");
    wait_until("live output", Duration::from_secs(5), || {
        ticks(&received.lock().expect("buf")).len() > 200
    });

    for round in 0..3 {
        let target = mgr
            .seed_target(session)
            .expect("seed_target")
            .expect("session exists");
        let since = bridge.pauses_seen();
        assert!(!bridge.delivered_past_pause(since));
        mgr.pause_control_clients(&target.pane_id, &target.control_clients)
            .expect("pause");
        wait_until("the pause fence", Duration::from_secs(5), || {
            bridge.delivered_past_pause(since)
        });
        let mark = received.lock().expect("buf").len();
        let seed = mgr
            .capture_seed(&target.pane_id, 1_000, &target.control_clients)
            .expect("capture_seed");
        wait_until("output after the cut", Duration::from_secs(5), || {
            ticks(&received.lock().expect("buf")[mark..]).len() > 5
        });
        let after = received.lock().expect("buf")[mark..].to_vec();
        let across = consecutive(&lines_across_the_cut(&seed, &after));
        assert!(
            across.is_ok(),
            "round {round}: the stream must resume exactly where the capture ends: \
             {across:?}; {}",
            around_the_cut(&seed, &after)
        );
    }
    drop(bridge);
}

/// One cut of [`a_seed_carries_the_escape_sequence_the_cut_split`]: the
/// program has written `before` and the first half of a sequence
/// (`pending`; none when the cut falls inside a word) and goes on when
/// `file` exists, with its rest and then `after`; `whole` is what the
/// terminal must receive.
struct Round<'a> {
    before: &'a [u8],
    pending: &'a [u8],
    file: &'a PathBuf,
    after: &'a [u8],
    whole: &'a [u8],
}

/// The seam after a seed is exact also inside a word or an escape
/// sequence: the program writes the first half of a word, then of a CSI,
/// then of an OSC, and waits each time. The seed's cut carries a word's
/// half on its last row and a sequence's half as `pending` (`capture-pane
/// -P`); the stream after the cut is the rest. Written behind the seed, the
/// two are the whole word or sequence, once, with no stray printable bytes
/// in front.
#[test]
fn a_seed_carries_the_escape_sequence_the_cut_split() {
    if !tmux_available() {
        eprintln!("native seed test: tmux not on PATH, skipping");
        return;
    }
    let server = Server(TmuxManager::with_socket(unique_socket()));
    let mgr = &server.0;
    let session = "seed-pending";
    let dir = std::env::temp_dir().join(unique_socket());
    std::fs::create_dir_all(&dir).expect("temp dir");
    let go_on = [dir.join("one"), dir.join("two"), dir.join("three")];
    let wait = |file: &PathBuf| format!("while [ ! -e {} ]; do sleep 0.02; done", file.display());
    session_running(
        mgr,
        session,
        &format!(
            "sh -c 'printf go; {}; printf \"od\\033[3\"; {}; printf \"1mred\\033]0;tit\"; {}; \
             printf \"le\\007after\"; sleep 30'",
            wait(&go_on[0]),
            wait(&go_on[1]),
            wait(&go_on[2])
        ),
        (60, 12),
    );
    let received: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = received.clone();
    let bridge = attach_via_control(
        mgr,
        session,
        12,
        Box::new(move |bytes| {
            sink.lock().expect("sink").extend_from_slice(&bytes);
            true
        }),
        Box::new(|_| {}),
    )
    .expect("attach_via_control");
    let contains = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);

    let rounds = [
        // The word first: tmux gives up a sequence left unfinished for 5 s
        // but `-P` goes on reporting it, so on a machine slow enough a cut
        // after one would carry it.
        Round {
            before: b"go",
            pending: b"",
            file: &go_on[0],
            after: b"od",
            whole: b"od\x1b[3",
        },
        Round {
            before: b"od",
            pending: b"\x1b[3",
            file: &go_on[1],
            after: b"red",
            whole: b"\x1b[31mred\x1b]0;tit",
        },
        Round {
            before: b"red",
            pending: b"\x1b]0;tit",
            file: &go_on[2],
            after: b"after",
            whole: b"\x1b]0;title\x07after",
        },
    ];
    for Round {
        before,
        pending,
        file,
        after,
        whole,
    } in rounds
    {
        wait_until("the first half", Duration::from_secs(5), || {
            contains(&received.lock().expect("buf"), before)
        });
        let target = mgr
            .seed_target(session)
            .expect("seed_target")
            .expect("session exists");
        let since = bridge.pauses_seen();
        mgr.pause_control_clients(&target.pane_id, &target.control_clients)
            .expect("pause");
        wait_until("the pause fence", Duration::from_secs(5), || {
            bridge.delivered_past_pause(since)
        });
        let mark = received.lock().expect("buf").len();
        let seed = mgr
            .capture_seed(&target.pane_id, 1_000, &target.control_clients)
            .expect("capture_seed");
        assert_eq!(
            seed.pending,
            pending,
            "the cut carries the half tmux holds: {:?}",
            String::from_utf8_lossy(&seed.pending)
        );
        assert!(
            contains(&seed.content, before),
            "the seed holds what came before"
        );

        std::fs::write(file, b"").expect("go on");
        wait_until("the rest", Duration::from_secs(5), || {
            contains(&received.lock().expect("buf")[mark..], after)
        });
        let mut stream = seed.pending.clone();
        stream.extend_from_slice(&received.lock().expect("buf")[mark..]);
        assert!(
            stream.starts_with(whole),
            "pending + the stream after the cut is the whole sequence: {:?}",
            String::from_utf8_lossy(&stream)
        );
    }
    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);
}
