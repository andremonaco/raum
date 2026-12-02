//! What the user types into a native terminal (`input` grid events), on its
//! way to the session's bridge (`native/PLAN.md`, wave 6, backend-6).
//!
//! * **Same handling as `terminal_send_keys`.** Before the bytes are
//!   written they go through its own pre-write step
//!   (`commands::terminal::before_keystrokes`): Enter arms activity recovery;
//!   Ctrl-C, or Escape while the agent is `Waiting`, aborts the turn, evicts
//!   parked permission writers and emits `agent-state-changed`.
//! * **Read across events.** The terminal reports each of its writes as an
//!   event of its own, and a paste is three (`CSI 200~`, the text,
//!   `CSI 201~`). Each session's writer reads with one `KeyReader`, which
//!   knows when it is inside a paste and carries a cut-off escape sequence
//!   into the next event, so pasted line breaks and control bytes are not
//!   taken for keys. Events are stamped when they arrive; the reader's
//!   recovery from a lost end marker goes by those stamps.
//! * **In order.** One writer task per session takes the events in the order
//!   the terminal sent them, so fast typing cannot be written out of order
//!   by the blocking pool.
//! * **Only for a live session.** A writer ends when its session is
//!   forgotten (whatever is still queued is dropped), and as soon as it finds
//!   no bridge to write to with nothing more queued (the next event starts a
//!   new one, with the same reader, so a paste it was in stays a paste). For
//!   [`FORGOTTEN_FOR`] after `forget`, events for the session are dropped on
//!   arrival: none starts a writer or reaches a session that has ended, in
//!   whichever order its cleanup and its bridge's removal run. A session
//!   that comes back under the same id (a failed reattach forgets it without
//!   killing tmux, and reconciling adopts it again) is live again as soon as
//!   a bridge is built for it ([`revive`]).
//! * **Broadcast.** For sessions the web listed with
//!   `native_grid_set_input_mirror`, every write is also forwarded to the web
//!   as an `input` `native-grid:event` (`sessionId`, `base64`), so the web
//!   can mirror the keys to the other members of a broadcast group. Other
//!   sessions' input never leaves Rust.
//!
//! Compiled as a child of `native_term` (`#[path]`), like the seed and the
//! snapshot modules beside it.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::commands::terminal::{KeyReader, Keystrokes, before_keystrokes};
use crate::state::AppHandleState;

/// How long events for a forgotten session are dropped on arrival: longer
/// than the grid can take to stop drawing a session that has ended. After
/// that an event finds no bridge, so its writer ends at once.
const FORGOTTEN_FOR: Duration = Duration::from_secs(60);

/// One run of input as the terminal wrote it, stamped when it arrived.
struct Chunk {
    data: Vec<u8>,
    at: Instant,
}

/// A session's writer task: the queue it drains, and which writer it is (a
/// writer that ends removes its own entry, never a newer writer's).
struct Writer {
    id: u64,
    queue: UnboundedSender<Chunk>,
}

#[derive(Default)]
struct Writers {
    by_session: HashMap<String, Writer>,
    /// Sessions forgotten within the last [`FORGOTTEN_FOR`], and when.
    forgotten: HashMap<String, Instant>,
    /// The reader of a writer that ended for lack of a bridge, for the
    /// session's next writer: where a paste stands, a cut-off sequence.
    readers: HashMap<String, KeyReader>,
    next_id: u64,
}

impl Writers {
    fn is_forgotten(&self, session_id: &str, now: Instant) -> bool {
        self.forgotten
            .get(session_id)
            .is_some_and(|&at| now.saturating_duration_since(at) < FORGOTTEN_FOR)
    }

    fn is_current(&self, session_id: &str, id: u64) -> bool {
        self.by_session
            .get(session_id)
            .is_some_and(|writer| writer.id == id)
    }
}

fn writers() -> MutexGuard<'static, Writers> {
    static WRITERS: OnceLock<Mutex<Writers>> = OnceLock::new();
    WRITERS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Sessions whose input the web mirrors (`native_grid_set_input_mirror`).
fn mirrored() -> &'static RwLock<HashSet<String>> {
    static MIRRORED: OnceLock<RwLock<HashSet<String>>> = OnceLock::new();
    MIRRORED.get_or_init(RwLock::default)
}

/// Where a writer's input goes: the app's ([`App`]) handles the keys,
/// writes to the bridge and mirrors; the tests' records.
trait Sink: Clone + Send + Sync + 'static {
    /// Write one run of input, whose keys are `keys`, to `session_id`.
    /// False: the session has no bridge, so nothing reached it.
    fn write(&self, session_id: &str, data: &[u8], keys: Keystrokes) -> bool;
}

struct App<R: Runtime>(AppHandle<R>);

// By hand: a derive would ask for `R: Clone`.
impl<R: Runtime> Clone for App<R> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<R: Runtime> Sink for App<R> {
    fn write(&self, session_id: &str, data: &[u8], keys: Keystrokes) -> bool {
        write(&self.0, session_id, data, keys)
    }
}

/// Queue bytes the user typed into `session_id`'s native terminal. Called on
/// the main thread, in the order the terminal reported them.
pub(super) fn send<R: Runtime>(app: &AppHandle<R>, session_id: &str, data: Vec<u8>) {
    let chunk = Chunk {
        data,
        at: Instant::now(),
    };
    enqueue(&App(app.clone()), session_id, chunk);
}

/// Hand `chunk` to the session's writer, starting one if it has none —
/// unless the session was forgotten.
fn enqueue<S: Sink>(sink: &S, session_id: &str, chunk: Chunk) {
    let mut writers = writers();
    if writers.is_forgotten(session_id, chunk.at) {
        return;
    }
    let chunk = match writers.by_session.get(session_id) {
        Some(writer) => match writer.queue.send(chunk) {
            Ok(()) => return,
            // Its writer is gone (it panicked): start a new one.
            Err(error) => error.0,
        },
        None => chunk,
    };
    let (queue, receiver) = unbounded_channel();
    let _ = queue.send(chunk);
    let id = writers.next_id;
    writers.next_id += 1;
    writers
        .by_session
        .insert(session_id.to_string(), Writer { id, queue });
    drop(writers);
    tauri::async_runtime::spawn(writer(sink.clone(), session_id.to_string(), id, receiver));
}

/// Drains one session's queue: one write at a time, in order, each run read
/// by the session's one [`KeyReader`]. Ends when the session is forgotten
/// ([`forget`] drops its entry and the sender) or has no bridge.
async fn writer<S: Sink>(
    sink: S,
    session_id: String,
    id: u64,
    mut queue: UnboundedReceiver<Chunk>,
) {
    let mut reader = writers().readers.remove(&session_id).unwrap_or_default();
    while let Some(chunk) = queue.recv().await {
        if !writers().is_current(&session_id, id) {
            // Forgotten: nothing more is written to the session.
            return;
        }
        let keys = reader.read(&chunk.data, chunk.at);
        let (sink_for_write, session) = (sink.clone(), session_id.clone());
        let written = tauri::async_runtime::spawn_blocking(move || {
            sink_for_write.write(&session, &chunk.data, keys)
        })
        .await
        .unwrap_or(true);
        if !written && retire(&session_id, id, &queue, &mut reader) {
            return;
        }
    }
}

/// End writer `id`, which found no bridge for `session_id`, unless more
/// input is queued for it (a bridge may be back for that). Runs under the
/// lock [`enqueue`] sends under, so no input slips in between; the next
/// input starts a new writer, which carries on with `reader`.
fn retire(
    session_id: &str,
    id: u64,
    queue: &UnboundedReceiver<Chunk>,
    reader: &mut KeyReader,
) -> bool {
    let mut writers = writers();
    if !queue.is_empty() {
        return false;
    }
    if writers.is_current(session_id, id) {
        writers.by_session.remove(session_id);
        writers
            .readers
            .insert(session_id.to_string(), std::mem::take(reader));
    }
    true
}

/// Write one run of typed bytes: the keystroke handling every typed input
/// gets, the bridge write, then — when the web mirrors this session — the
/// bytes to the web. False when the session has no bridge.
fn write<R: Runtime>(app: &AppHandle<R>, session_id: &str, data: &[u8], keys: Keystrokes) -> bool {
    let state = app.state::<AppHandleState>();
    if let Err(error) = before_keystrokes(app, &state, session_id, keys) {
        tracing::warn!(%error, session_id, "native_term: keystroke handling failed");
    }
    let bridge = state
        .terminals
        .lock()
        .ok()
        .and_then(|reg| reg.get_bridge(session_id));
    if let Some(bridge) = &bridge
        && let Err(error) = bridge.write_input(data)
    {
        tracing::warn!(%error, session_id, "native_term: writing input failed");
    }
    if is_mirrored(session_id) {
        let event = mirror_event(session_id, data);
        if let Err(error) = app.emit("native-grid:event", event) {
            tracing::warn!(%error, "native_term: emitting mirrored input failed");
        }
    }
    bridge.is_some()
}

/// The `input` event the web gets for a mirrored session: the shape the
/// grid itself sends.
fn mirror_event(session_id: &str, data: &[u8]) -> serde_json::Value {
    serde_json::json!({
        "type": "input",
        "sessionId": session_id,
        "base64": encode_base64(data),
    })
}

fn is_mirrored(session_id: &str) -> bool {
    mirrored()
        .read()
        .is_ok_and(|sessions| sessions.contains(session_id))
}

/// Replace the set of mirrored sessions (empty: broadcast is off).
pub(super) fn set_mirrored(session_ids: Vec<String>) {
    let mut sessions = mirrored().write().unwrap_or_else(PoisonError::into_inner);
    *sessions = session_ids
        .into_iter()
        .filter(|id| !id.is_empty())
        .collect();
}

/// Forget a session that is gone: its writer (which ends without writing
/// what is still queued, and its reader with it), its mirror membership,
/// and for [`FORGOTTEN_FOR`] any input that still arrives for it.
pub(super) fn forget(session_id: &str) {
    let now = Instant::now();
    {
        let mut writers = writers();
        writers.by_session.remove(session_id);
        writers.readers.remove(session_id);
        writers
            .forgotten
            .retain(|_, at| now.saturating_duration_since(*at) < FORGOTTEN_FOR);
        writers.forgotten.insert(session_id.to_string(), now);
    }
    mirrored()
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(session_id);
}

/// A bridge is being built for `session_id`: it is live, whatever `forget`
/// said before (a reattach that failed forgets a session without killing its
/// tmux session, and reconciling adopts it again under the same id). Input
/// reaches it again from here on.
pub(super) fn revive(session_id: &str) {
    writers().forgotten.remove(session_id);
}

/// Standard base64 with padding (what `decode_base64` reads back, and what
/// the web's `atob` takes).
pub(super) fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let sextet = |shift: u32| char::from(ALPHABET[((n >> shift) & 63) as usize]);
        out.push(sextet(18));
        out.push(sextet(12));
        out.push(if chunk.len() > 1 { sextet(6) } else { '=' });
        out.push(if chunk.len() > 2 { sextet(0) } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn encodes_standard_padded_base64() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"h"), "aA==");
        assert_eq!(encode_base64(b"hi"), "aGk=");
        assert_eq!(encode_base64(b"hello"), "aGVsbG8=");
        assert_eq!(encode_base64(&[0x1b]), "Gw==");
        assert_eq!(encode_base64(&[0xff, 0xef]), "/+8=");
        for sample in [
            &b"\x1b[A\r"[..],
            "✓ à la mode".as_bytes(),
            &[0, 1, 2, 3, 254, 255],
        ] {
            assert_eq!(
                super::super::decode_base64(&encode_base64(sample)).as_deref(),
                Some(sample)
            );
        }
    }

    /// Only the sessions the web listed are mirrored, and an empty list
    /// turns mirroring off; a forgotten session leaves the set.
    #[test]
    fn the_mirror_set_is_replaced_whole() {
        set_mirrored(vec![
            "raum-mirror-a".into(),
            "raum-mirror-b".into(),
            String::new(),
        ]);
        assert!(is_mirrored("raum-mirror-a") && is_mirrored("raum-mirror-b"));
        assert!(!is_mirrored(""));
        forget("raum-mirror-b");
        assert!(is_mirrored("raum-mirror-a") && !is_mirrored("raum-mirror-b"));
        set_mirrored(Vec::new());
        assert!(!is_mirrored("raum-mirror-a"));
    }

    #[test]
    fn a_mirrored_write_reaches_the_web_as_the_grid_s_input_event() {
        let event = mirror_event("raum-x", b"ls\r");
        assert_eq!(
            event,
            serde_json::json!({ "type": "input", "sessionId": "raum-x", "base64": "bHMN" })
        );
    }

    /// A write the recorder saw: the bytes and the keys read in them.
    type Written = (Vec<u8>, Keystrokes);

    /// A stand-in for the app: records each write, can play a session
    /// without a bridge, and can hold its first write until released.
    #[derive(Clone, Default)]
    struct Recorder {
        written: Arc<Mutex<Vec<Written>>>,
        /// Writes that found no bridge.
        refused: Arc<AtomicUsize>,
        no_bridge: Arc<AtomicBool>,
        /// Writes started; writes running right now; whether two ever ran
        /// at once.
        started: Arc<AtomicUsize>,
        running: Arc<AtomicUsize>,
        overlapped: Arc<AtomicBool>,
        /// When set, the next write waits for a message on it.
        gate: Arc<Mutex<Option<mpsc::Receiver<()>>>>,
    }

    impl Recorder {
        fn hold_next_write(&self) -> mpsc::Sender<()> {
            let (release, gate) = mpsc::channel();
            *self.gate.lock().expect("gate") = Some(gate);
            release
        }

        fn written(&self) -> Vec<Written> {
            self.written.lock().expect("written").clone()
        }

        fn data(&self) -> Vec<Vec<u8>> {
            self.written().into_iter().map(|(data, _)| data).collect()
        }
    }

    impl Sink for Recorder {
        fn write(&self, _session_id: &str, data: &[u8], keys: Keystrokes) -> bool {
            // Read before `started` tells a test this write is under way, so
            // flipping the flag after that changes only later writes.
            let bridged = !self.no_bridge.load(Ordering::SeqCst);
            self.started.fetch_add(1, Ordering::SeqCst);
            if self.running.fetch_add(1, Ordering::SeqCst) > 0 {
                self.overlapped.store(true, Ordering::SeqCst);
            }
            let gate = self.gate.lock().expect("gate").take();
            if let Some(gate) = gate {
                let _ = gate.recv();
            }
            std::thread::sleep(Duration::from_micros(20));
            if bridged {
                let mut written = self.written.lock().expect("written");
                written.push((data.to_vec(), keys));
            } else {
                self.refused.fetch_add(1, Ordering::SeqCst);
            }
            self.running.fetch_sub(1, Ordering::SeqCst);
            bridged
        }
    }

    fn send_to(recorder: &Recorder, session_id: &str, data: &[u8]) {
        let chunk = Chunk {
            data: data.to_vec(),
            at: Instant::now(),
        };
        enqueue(recorder, session_id, chunk);
    }

    fn has_writer(session_id: &str) -> bool {
        writers().by_session.contains_key(session_id)
    }

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting: {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    const NOTHING: Keystrokes = Keystrokes {
        submit: false,
        interrupt: false,
        escape: false,
    };
    const ENTER: Keystrokes = Keystrokes {
        submit: true,
        interrupt: false,
        escape: false,
    };
    const CTRL_C: Keystrokes = Keystrokes {
        submit: false,
        interrupt: true,
        escape: false,
    };

    /// Several threads sending at once: every run is written, one at a
    /// time, in the order the sends went through.
    #[test]
    fn writes_keep_their_order_under_concurrent_sends() {
        let id = "raum-input-order";
        let recorder = Recorder::default();
        let sent = Arc::new(Mutex::new(Vec::new()));
        let threads: Vec<_> = (0..4)
            .map(|thread| {
                let (recorder, sent) = (recorder.clone(), sent.clone());
                std::thread::spawn(move || {
                    for n in 0..50 {
                        let data = format!("{thread}:{n};").into_bytes();
                        // The log's lock spans the send, so the log has the
                        // order the sends reached the queue in.
                        let mut sent = sent.lock().expect("sent");
                        send_to(&recorder, id, &data);
                        sent.push(data);
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().expect("sender");
        }
        wait_until("200 writes", || recorder.written().len() == 200);
        assert_eq!(recorder.data(), *sent.lock().expect("sent"));
        assert!(
            !recorder.overlapped.load(Ordering::SeqCst),
            "writes overlapped"
        );
        assert!(has_writer(id), "the writer lives while the bridge does");
        forget(id);
        assert!(!has_writer(id));
    }

    /// The terminal's three paste writes reach the writer as three events;
    /// its one reader sees text, not keys, and the bytes go out unchanged.
    #[test]
    fn a_paste_split_across_events_is_written_as_text() {
        let id = "raum-input-paste";
        let recorder = Recorder::default();
        let runs: [&[u8]; 5] = [b"\x1b[200~", b"one\rtwo\x03", b"\x1b[201~", b"\r", b"\x03"];
        for run in runs {
            send_to(&recorder, id, run);
        }
        wait_until("5 writes", || recorder.written().len() == 5);
        let written = recorder.written();
        let keys: Vec<Keystrokes> = written.iter().map(|(_, keys)| *keys).collect();
        assert_eq!(keys, [NOTHING, NOTHING, NOTHING, ENTER, CTRL_C]);
        assert_eq!(recorder.data(), runs.map(<[u8]>::to_vec));
        forget(id);
    }

    /// A session without a bridge keeps no writer: the input goes nowhere
    /// and the writer ends. Once the bridge is there, input flows again.
    #[test]
    fn a_session_without_a_bridge_keeps_no_writer() {
        let id = "raum-input-no-bridge";
        let recorder = Recorder::default();
        recorder.no_bridge.store(true, Ordering::SeqCst);
        send_to(&recorder, id, b"ls\r");
        wait_until("the writer ends", || {
            recorder.refused.load(Ordering::SeqCst) == 1 && !has_writer(id)
        });
        assert!(recorder.written().is_empty());

        recorder.no_bridge.store(false, Ordering::SeqCst);
        send_to(&recorder, id, b"\r");
        wait_until("the write", || recorder.written().len() == 1);
        assert_eq!(recorder.written(), [(b"\r".to_vec(), ENTER)]);
        forget(id);
    }

    /// A writer that finds no bridge while more input is queued stays and
    /// writes it (the bridge may be back): nothing queued is lost.
    #[test]
    fn a_writer_without_a_bridge_keeps_what_is_queued() {
        let id = "raum-input-bridge-back";
        let recorder = Recorder::default();
        recorder.no_bridge.store(true, Ordering::SeqCst);
        let release = recorder.hold_next_write();
        send_to(&recorder, id, b"a");
        wait_until("the first write", || {
            recorder.started.load(Ordering::SeqCst) == 1
        });
        send_to(&recorder, id, b"b");
        send_to(&recorder, id, b"c");
        recorder.no_bridge.store(false, Ordering::SeqCst);
        release.send(()).expect("release");
        wait_until("the queued writes", || recorder.written().len() == 2);
        assert_eq!(recorder.data(), [b"b".to_vec(), b"c".to_vec()]);
        assert!(has_writer(id));
        forget(id);
    }

    /// Input that arrives after `forget` starts no writer and writes
    /// nothing.
    #[test]
    fn input_after_forget_is_dropped() {
        let id = "raum-input-forgotten";
        let recorder = Recorder::default();
        forget(id);
        send_to(&recorder, id, b"\x03");
        assert!(!has_writer(id), "no writer for a forgotten session");
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(recorder.started.load(Ordering::SeqCst), 0);
    }

    /// A failed reattach forgets a session whose tmux session lives on, and
    /// reconciling adopts it again under the same id: once a bridge is built
    /// for it its keys — Ctrl-C included — are written again, not dropped
    /// for the tombstone's minute.
    #[test]
    fn a_session_adopted_again_takes_input_again() {
        let id = "raum-input-adopted";
        let recorder = Recorder::default();
        forget(id);
        send_to(&recorder, id, b"\x03");
        assert!(!has_writer(id));
        revive(id);
        send_to(&recorder, id, b"\x03");
        wait_until("the write", || recorder.written().len() == 1);
        assert_eq!(recorder.written(), [(b"\x03".to_vec(), CTRL_C)]);
        forget(id);
    }

    /// A writer that ends for lack of a bridge in the middle of a paste
    /// hands its reader on: the rest of the paste, written by the next
    /// writer once the bridge is back, is still text, not keys.
    #[test]
    fn a_paste_survives_a_writer_ending_for_lack_of_a_bridge() {
        let id = "raum-input-paste-retired";
        let recorder = Recorder::default();
        recorder.no_bridge.store(true, Ordering::SeqCst);
        send_to(&recorder, id, b"\x1b[200~");
        wait_until("the writer ends", || {
            recorder.refused.load(Ordering::SeqCst) == 1 && !has_writer(id)
        });
        recorder.no_bridge.store(false, Ordering::SeqCst);
        for run in [&b"one\rtwo\x03"[..], b"\x1b[201~", b"\r"] {
            send_to(&recorder, id, run);
        }
        wait_until("3 writes", || recorder.written().len() == 3);
        let keys: Vec<Keystrokes> = recorder.written().iter().map(|(_, keys)| *keys).collect();
        assert_eq!(keys, [NOTHING, NOTHING, ENTER], "inside the paste: no keys");
        forget(id);
        assert!(
            !writers().readers.contains_key(id),
            "forget drops the reader"
        );
    }

    /// `forget` while a write is running: what is still queued is never
    /// written.
    #[test]
    fn forget_drops_what_is_still_queued() {
        let id = "raum-input-forget-midway";
        let recorder = Recorder::default();
        let release = recorder.hold_next_write();
        send_to(&recorder, id, b"first");
        wait_until("the first write", || {
            recorder.started.load(Ordering::SeqCst) == 1
        });
        send_to(&recorder, id, b"second");
        send_to(&recorder, id, b"third");
        forget(id);
        release.send(()).expect("release");
        wait_until("the first write ends", || recorder.written().len() == 1);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(recorder.data(), [b"first".to_vec()]);
        assert_eq!(recorder.started.load(Ordering::SeqCst), 1);
        assert!(!has_writer(id));
    }

    /// The memory of forgotten sessions is bounded in time: an old entry is
    /// pruned by the next `forget`, and no longer blocks input.
    #[test]
    fn forgotten_sessions_are_remembered_for_a_while() {
        let (old, new) = ("raum-input-forgotten-long-ago", "raum-input-forgotten-now");
        let Some(long_ago) = Instant::now().checked_sub(FORGOTTEN_FOR + Duration::from_secs(1))
        else {
            return;
        };
        writers().forgotten.insert(old.to_string(), long_ago);
        assert!(!writers().is_forgotten(old, Instant::now()));
        forget(new);
        assert!(!writers().forgotten.contains_key(old), "pruned");
        assert!(writers().is_forgotten(new, Instant::now()));
    }
}
