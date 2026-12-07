//! History on demand (`native/PLAN.md`, contract 8): a native terminal starts
//! with the newest 10 000 tmux rows and is seeded again, deeper, when the
//! user scrolls to its top. These tests pin what makes that seamless — a
//! deeper capture is exactly the older rows followed by the same tail as
//! the shallower one, and the seed's command list reports tmux's history
//! size at the cut — and measure what a deep seed costs (`deep_seed_cost`,
//! `#[ignore]`d: `cargo test -p raum-tmux --test deep_history -- --ignored
//! --nocapture`).
//!
//! Each test runs its own tmux server on a unique socket (never `raum` or
//! `raum-dev`) and skips when `tmux` is not on `$PATH`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use raum_tmux::manager::PaneSeed;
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
    format!("raum-deep-test-{}-{}-{}", std::process::id(), nanos, seq)
}

/// Kills the test's server however the test ends.
struct Server(TmuxManager);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill_server();
    }
}

/// A session running `program`, started as raum starts harnesses: a
/// placeholder, then `respawn-pane`.
fn session_running(mgr: &TmuxManager, id: &str, program: &str, size: (u32, u32)) {
    mgr.new_session(id, &PathBuf::from("/tmp"), Some("placeholder"), Some(size))
        .expect("new-session");
    mgr.respawn_with(id, program).expect("respawn-pane");
}

fn wait_until(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Wait until the pane's history has reached `rows` and stopped growing.
fn wait_for_history(mgr: &TmuxManager, id: &str, rows: u32) {
    let mut last = (0, Instant::now());
    wait_until(
        &format!("{rows} history rows in {id}"),
        Duration::from_secs(60),
        || {
            let now = mgr
                .seed_target(id)
                .ok()
                .flatten()
                .map_or(0, |t| t.history_size);
            if now != last.0 {
                last = (now, Instant::now());
                return false;
            }
            now >= rows && last.1.elapsed() > Duration::from_millis(200)
        },
    );
}

/// The `row NNNNNN` numbers in a capture, in order.
fn row_numbers(bytes: &[u8]) -> Vec<u32> {
    String::from_utf8_lossy(bytes)
        .split("row ")
        .skip(1)
        .filter_map(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .collect()
}

// The `bytecount` crate clippy suggests is not worth a dependency for a test
// helper (`manager.rs` makes the same call).
#[allow(clippy::naive_bytecount)]
fn lines(bytes: &[u8]) -> usize {
    // No `bytecount` dependency for a test helper.
    #[allow(clippy::naive_bytecount)]
    let count = bytes.iter().filter(|&&b| b == b'\n').count();
    count
}

/// The guarantee a deeper seed rests on: tmux's rows, captured 20 000 deep
/// (`capture_seed_window`, the seed's capture, in 10 000-row chunks), are
/// the 10 000 rows above the 10 000-row capture followed by that capture
/// byte for byte — so the terminal, seeded deeper, ends with exactly the
/// rows it showed, and only rows are added above them. The capture's own
/// command list reports tmux's history size at the cut, and a window deeper
/// than tmux's history is all of it.
#[test]
fn a_deeper_capture_is_the_earlier_rows_then_the_same_tail() {
    if !tmux_available() {
        eprintln!("deep history test: tmux not on PATH, skipping");
        return;
    }
    let server = Server(TmuxManager::with_socket(unique_socket()));
    let mgr = &server.0;
    let id = "deep-rows";
    // 25 000 numbered, coloured rows, none wider than the pane; then quiet.
    session_running(
        mgr,
        id,
        "sh -c 'awk \"BEGIN { for (i = 1; i <= 25000; i++) \
         printf \\\"\\\\033[3%dmrow %06d\\\\033[0m tail\\\\n\\\", i % 8, i }\"; \
         exec sleep 600'",
        (80, 20),
    );
    // Every row printed, plus the empty row the cursor sits on, on a
    // 20-row screen.
    let history = 25_000 + 1 - 20;
    wait_for_history(mgr, id, history);
    let target = mgr.seed_target(id).expect("lookup").expect("session");
    assert_eq!(target.history_size, history);

    let capture = |rows| {
        mgr.capture_seed_window(&target.pane_id, rows, target.history_size, &[])
            .expect("capture")
    };
    let (shallow, deep, all) = (capture(10_000), capture(20_000), capture(100_000));
    let single = mgr
        .capture_seed(&target.pane_id, 10_000, &[])
        .expect("one capture");
    assert_eq!(shallow.content, single.content, "one chunk is one capture");

    for seed in [&shallow, &deep, &all] {
        assert_eq!(seed.modes.history_size, history, "history at the cut");
        assert_eq!(seed.modes, shallow.modes, "the same pane state");
    }
    // 10 000 history rows and the 20 screen rows.
    assert_eq!(lines(&shallow.content), 10_000 + 20);
    assert_eq!(lines(&deep.content), 20_000 + 20);
    assert_eq!(lines(&all.content), history as usize + 20);

    assert!(
        deep.content.ends_with(&shallow.content),
        "the deeper capture ends with the shallower one, byte for byte"
    );
    let older = &deep.content[..deep.content.len() - shallow.content.len()];
    assert_eq!(lines(older), 10_000, "exactly 10 000 rows above it");
    let (older_rows, tail_rows) = (row_numbers(older), row_numbers(&shallow.content));
    assert_eq!(older_rows.len(), 10_000);
    for rows in [&older_rows, &tail_rows] {
        assert!(
            rows.windows(2).all(|w| w[1] == w[0] + 1),
            "consecutive rows"
        );
    }
    assert_eq!(
        older_rows.last().map(|n| n + 1),
        tail_rows.first().copied(),
        "no row missing or repeated at the seam"
    );
    assert_eq!(tail_rows.last(), Some(&25_000));
    assert_eq!(
        row_numbers(&all.content).first(),
        Some(&1),
        "from the first row"
    );
    assert!(all.content.ends_with(&deep.content));
}

/// A pane inside a full-screen program: its normal buffer, captured 20 000
/// rows deep (two chunks), is the 10 000 older rows followed by the 10 000-row
/// capture, and the frame above it is the same.
#[test]
fn a_deeper_alternate_capture_is_the_earlier_rows_then_the_same_tail() {
    if !tmux_available() {
        eprintln!("deep history test: tmux not on PATH, skipping");
        return;
    }
    let server = Server(TmuxManager::with_socket(unique_socket()));
    let mgr = &server.0;
    let id = "deep-alternate";
    session_running(
        mgr,
        id,
        "sh -c 'awk \"BEGIN { for (i = 1; i <= 25000; i++) \
         printf \\\"\\\\033[3%dmrow %06d\\\\033[0m tail\\\\n\\\", i % 8, i }\"; \
         printf \"\\033[?1049h\\033[HFRAME\"; exec sleep 600'",
        (80, 20),
    );
    let history = 25_000 + 1 - 20;
    wait_for_history(mgr, id, history);
    wait_until("the frame", Duration::from_secs(10), || {
        mgr.seed_target(id)
            .ok()
            .flatten()
            .is_some_and(|t| t.alternate_on)
    });
    let target = mgr.seed_target(id).expect("lookup").expect("session");
    assert_eq!(target.history_size, history);
    let capture = |rows| {
        mgr.capture_seed_alternate(&target.pane_id, rows, target.history_size, &[])
            .expect("capture")
    };
    let (shallow, deep) = (capture(10_000), capture(20_000));
    assert!(shallow.modes.alternate_on && deep.modes.alternate_on);
    assert_eq!(shallow.alternate, deep.alternate, "the same frame");
    assert!(
        String::from_utf8_lossy(deep.alternate.as_deref().unwrap_or_default()).contains("FRAME")
    );
    // History rows, then the 20 rows of the normal screen saved under it.
    assert_eq!(lines(&shallow.content), 10_000 + 20);
    assert_eq!(lines(&deep.content), 20_000 + 20);
    assert!(deep.content.ends_with(&shallow.content));
    let older = &deep.content[..deep.content.len() - shallow.content.len()];
    let (older_rows, tail_rows) = (row_numbers(older), row_numbers(&shallow.content));
    assert_eq!(older_rows.len(), 10_000);
    assert_eq!(older_rows.last().map(|n| n + 1), tail_rows.first().copied());
}

/// A history row's line wider than the pane is several tmux rows; a window
/// whose top falls inside such a line starts with the part of it in the
/// window (`capture-pane -J` joins only what it captures). The deeper
/// capture then holds the whole line, and the rows below it are the same.
#[test]
fn a_window_boundary_inside_a_wrapped_line_keeps_the_rows_below_it() {
    if !tmux_available() {
        eprintln!("deep history test: tmux not on PATH, skipping");
        return;
    }
    let server = Server(TmuxManager::with_socket(unique_socket()));
    let mgr = &server.0;
    let id = "deep-wrapped";
    // 300 lines of 30 columns on a 20-column pane: two rows each.
    session_running(
        mgr,
        id,
        "sh -c 'awk \"BEGIN { for (i = 1; i <= 300; i++) \
         printf \\\"row %06d abcdefghijklmnopqrs\\\\n\\\", i }\"; exec sleep 600'",
        (20, 10),
    );
    let history = 600 + 1 - 10;
    wait_for_history(mgr, id, history);
    let target = mgr.seed_target(id).expect("lookup").expect("session");
    // History rows count from the screen up: with 591 of them, the 100th
    // is the second row of a two-row line.
    let shallow = mgr
        .capture_seed(&target.pane_id, 100, &[])
        .expect("shallow");
    let deep = mgr.capture_seed(&target.pane_id, 200, &[]).expect("deep");
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let (shallow, deep) = (text(&shallow.content), text(&deep.content));
    let first = shallow.lines().next().expect("a first row");
    assert!(
        !first.starts_with("row "),
        "starts inside a wrapped line: {first:?}"
    );
    let below: String = shallow.split_inclusive('\n').skip(1).collect();
    assert!(deep.ends_with(&below), "the same rows below the boundary");
    let above = &deep[..deep.len() - below.len()];
    let whole = above.lines().last().expect("the boundary's line");
    assert!(
        whole.starts_with("row ") && whole.ends_with(first) && whole.len() > first.len(),
        "the deeper capture holds the whole line: {whole:?} / {first:?}"
    );
}

/// Every `tick<N>` number in `bytes`, in order.
fn ticks(bytes: &[u8]) -> Vec<u64> {
    String::from_utf8_lossy(bytes)
        .split("tick")
        .skip(1)
        .filter_map(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .collect()
}

/// The lines of a two-phase seed's older rows (`head`), its rest and the
/// stream after its cut (`after`, up to its last line break), joined as the
/// terminal joins them, without CRs and without the resets a chunked
/// capture puts at its seams. The cut can fall inside a line: its start on
/// the seed's last row, its rest opening the stream (see
/// `lines_across_the_cut` in `native_seed.rs`).
fn lines_across_the_cut(head: &[u8], seed: &PaneSeed, after: &[u8]) -> Vec<String> {
    assert_eq!(
        seed.modes.cursor_y + 1,
        seed.modes.height,
        "the output scrolls: the cursor is on the capture's last row"
    );
    let rows = seed.content.strip_suffix(b"\n").unwrap_or(&seed.content);
    let whole = after.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    String::from_utf8_lossy(&[head, rows, &after[..whole]].concat())
        .replace("\x1b[0m\x1b]8;;\x1b\\", "")
        .split_terminator('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
        .collect()
}

/// Whether `lines` are `tick<N>`, `tick<N+1>`, … byte for byte: every row
/// once, in order. The error names the first line out of place.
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

/// A deep seed in two phases while output never stops, against a live
/// control bridge: the older rows before the cut (`capture_seed_head`, no
/// pause), the rest under it (`capture_seed_after`, paused, with the
/// continue). The window holds every row exactly once, in order, and the
/// bridge's stream resumes exactly after the capture's last row — three
/// times in a row. Prints how long each phase took.
#[test]
fn a_deep_two_phase_seed_cuts_exactly_while_output_never_stops() {
    if !tmux_available() {
        eprintln!("deep history test: tmux not on PATH, skipping");
        return;
    }
    let server = Server(TmuxManager::with_socket(unique_socket()));
    let mgr = &server.0;
    let id = "deep-two-phase";
    session_running(
        mgr,
        id,
        "sh -c 'awk \"BEGIN { for (i = 1; i <= 30000; i++) printf \\\"tick%d\\\\n\\\", i }\"; \
         i=30000; while :; do i=$((i+1)); printf \"tick%d\\n\" $i; sleep 0.002; done'",
        (80, 20),
    );
    let received: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = received.clone();
    let bridge = attach_via_control(
        mgr,
        id,
        20,
        Box::new(move |bytes| {
            sink.lock().expect("sink").extend_from_slice(&bytes);
            true
        }),
        Box::new(|_| {}),
    )
    .expect("attach_via_control");
    wait_for_history_at_least(mgr, id, 29_000);
    let target = mgr.seed_target(id).expect("lookup").expect("session");
    if !mgr.capture_takes_row_formats(&target.pane_id) {
        eprintln!("deep history test: this tmux does not expand row formats, skipping");
        return;
    }
    for round in 0..3 {
        let target = mgr.seed_target(id).expect("lookup").expect("session");
        let started = Instant::now();
        let head = mgr
            .capture_seed_head(&target.pane_id, 25_000, target.history_size, target.width)
            .expect("head")
            .expect("a head");
        let head_time = started.elapsed();
        assert_eq!(head.end - head.start, 15_000, "round {round}");
        mgr.pause_control_clients(&target.pane_id, &target.control_clients)
            .expect("pause");
        std::thread::sleep(Duration::from_millis(150));
        let mark = received.lock().expect("buf").len();
        let started = Instant::now();
        let seed = mgr
            .capture_seed_after(&target.pane_id, &head, &target.control_clients)
            .expect("after");
        let cut_time = started.elapsed();
        let rows = ticks(&[&head.content[..], &seed.content].concat());
        assert!(rows.len() >= 25_000, "round {round}: {}", rows.len());
        wait_until("output after the cut", Duration::from_secs(5), || {
            ticks(&received.lock().expect("buf")[mark..]).len() > 5
        });
        let after = received.lock().expect("buf")[mark..].to_vec();
        let across = consecutive(&lines_across_the_cut(&head.content, &seed, &after));
        assert!(
            across.is_ok(),
            "round {round}: every row once, in order, and the stream resuming exactly \
             where the capture ends: {across:?} (it ends {:?}, the stream starts {:?})",
            String::from_utf8_lossy(&seed.content[seed.content.len().saturating_sub(32)..]),
            String::from_utf8_lossy(&after[..after.len().min(32)])
        );
        eprintln!(
            "two-phase seed, round {round}: {} rows; head {} ms (no pause), \
             cut {} ms (paused)",
            rows.len(),
            head_time.as_millis(),
            cut_time.as_millis()
        );
    }
    drop(bridge);
}

fn wait_for_history_at_least(mgr: &TmuxManager, id: &str, rows: u32) {
    wait_until(
        &format!("{rows} history rows"),
        Duration::from_secs(60),
        || {
            mgr.seed_target(id)
                .ok()
                .flatten()
                .is_some_and(|t| t.history_size >= rows)
        },
    );
}

/// What a deep seed costs, against a realistic pane at tmux's full history:
/// 120 × 40, 90 000+ history rows of agent-like output (colours, bold,
/// box-drawing, wide characters). For each window: the time tmux takes to
/// run the seed's command list (modes + capture; with the session's control
/// clients paused, this is how long the native terminal's live output is
/// held for the capture — and, tmux being single-threaded, how long every
/// other pane on the server waits), the capture's size, and the tmux
/// server's resident memory after it. Once as the seed captures
/// (`capture_seed_window`, 10 000-row chunks), once as one capture
/// (`capture_seed`), each on a fresh server. The Rust side's build is
/// measured in `src-tauri`'s `native_seed` replica bench.
#[test]
#[ignore = "benchmark: run with --ignored --nocapture"]
fn deep_seed_cost() {
    if !tmux_available() {
        eprintln!("deep history bench: tmux not on PATH, skipping");
        return;
    }
    for chunked in [true, false] {
        bench_captures(chunked);
    }
}

fn bench_captures(chunked: bool) {
    let server = Server(TmuxManager::with_socket(unique_socket()));
    let mgr = &server.0;
    let id = "deep-bench";
    session_running(
        mgr,
        id,
        "sh -c 'awk \"BEGIN { for (i = 1; i <= 105000; i++) \
         printf \\\"\\\\033[1;3%dm● step %06d\\\\033[0m \\\\033[2m│\\\\033[0m reading \
         src/components/terminal-grid/pane-%d.tsx \\\\033[36m(+%d −%d)\\\\033[0m 終端 \
         lorem ipsum dolor sit amet\\\\n\\\", i % 7 + 1, i, i % 97, i % 13, i % 5 }\"; \
         exec sleep 600'",
        (120, 40),
    );
    // At its limit tmux drops a tenth of the history at once, so a full
    // pane holds 90 000 to 100 000 rows.
    wait_for_history(mgr, id, 90_000);
    let target = mgr.seed_target(id).expect("lookup").expect("session");
    let server_pid = Command::new("tmux")
        .args(["-L", &mgr.socket, "display-message", "-p", "#{pid}"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let rss_mib = || {
        Command::new("ps")
            .args(["-o", "rss=", "-p", &server_pid])
            .output()
            .ok()
            .and_then(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .parse::<u64>()
                    .ok()
            })
            .unwrap_or(0)
            / 1024
    };
    let how = if chunked { "chunked" } else { "single " };
    eprintln!(
        "deep seed bench [{how}]: pane {}x{}, history {} rows, tmux RSS {} MiB",
        target.width,
        target.height,
        target.history_size,
        rss_mib()
    );
    if chunked && mgr.capture_takes_row_formats(&target.pane_id) {
        for window in [20_000_u32, 50_000, 100_000] {
            let mut heads = Vec::new();
            let mut cuts = Vec::new();
            let mut rows = 0;
            for _ in 0..5 {
                let target = mgr.seed_target(id).expect("lookup").expect("session");
                let started = Instant::now();
                let head = mgr
                    .capture_seed_head(&target.pane_id, window, target.history_size, target.width)
                    .expect("head")
                    .expect("a head");
                heads.push(started.elapsed());
                let started = Instant::now();
                let seed = mgr
                    .capture_seed_after(&target.pane_id, &head, &[])
                    .expect("after");
                cuts.push(started.elapsed());
                rows = lines(&head.content) + lines(&seed.content);
            }
            heads.sort();
            cuts.sort();
            eprintln!(
                "deep seed bench [two-phase]: window {window:>6}: {rows:>6} rows, \
                 head (before the hold) median {:>4} ms, cut (held, tmux busy) median {:>4} ms, \
                 max {:>4} ms; tmux RSS {} MiB",
                heads[heads.len() / 2].as_millis(),
                cuts[cuts.len() / 2].as_millis(),
                cuts[cuts.len() - 1].as_millis(),
                rss_mib(),
            );
        }
    }
    for window in [10_000_u32, 20_000, 50_000, 100_000] {
        let mut times = Vec::new();
        let mut bytes = 0;
        let mut rows = 0;
        for _ in 0..5 {
            let started = Instant::now();
            let seed = if chunked {
                mgr.capture_seed_window(&target.pane_id, window, target.history_size, &[])
            } else {
                mgr.capture_seed(&target.pane_id, window, &[])
            }
            .expect("capture");
            times.push(started.elapsed());
            bytes = seed.content.len();
            rows = lines(&seed.content);
        }
        times.sort();
        eprintln!(
            "deep seed bench [{how}]: window {window:>6}: {rows:>6} rows, {:>5.1} MiB, \
             command list min {:>4} ms, median {:>4} ms, max {:>4} ms; tmux RSS {} MiB",
            mib(bytes),
            times[0].as_millis(),
            times[times.len() / 2].as_millis(),
            times[times.len() - 1].as_millis(),
            rss_mib(),
        );
    }
}

#[allow(clippy::cast_precision_loss)]
fn mib(bytes: usize) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}
