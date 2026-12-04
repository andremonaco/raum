//! Pane input plumbing: keystrokes from the native terminal and from the web
//! (broadcast), and drag-and-drop paste payloads.

use std::borrow::Cow;
use std::time::{Duration, Instant};

use raum_core::agent::AgentState;
use tauri::{AppHandle, Emitter, Runtime};

use crate::state::AppHandleState;

#[tauri::command]
pub async fn terminal_send_keys<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppHandleState>,
    session_id: String,
    keys: String,
) -> Result<(), String> {
    // One run from the web (broadcast mirroring another terminal's input),
    // read on its own.
    before_keystrokes(&app, &state, &session_id, Keystrokes::read(keys.as_bytes()))?;
    let bridge = {
        let reg = state
            .terminals
            .lock()
            .map_err(|e| format!("terminals lock: {e}"))?;
        reg.get_bridge(&session_id)
    };
    let Some(bridge) = bridge else {
        return Err("not-found".to_string());
    };
    let bytes = keys.into_bytes();
    tokio::task::spawn_blocking(move || bridge.write_input(&bytes))
        .await
        .map_err(|e| format!("spawn_blocking join: {e}"))?
        .map_err(|e| format!("bridge write: {e}"))
}

/// What typed input means to the session's agent before it is written —
/// shared by every path keystrokes take to a pane, so the two cannot drift
/// apart: the web's [`terminal_send_keys`] (one run, read by
/// [`Keystrokes::read`]) and the native terminal's `input` events
/// (`native_input.rs`, read across events by the session's [`KeyReader`]).
///
/// * Enter arms output-based activity recovery (the prompt was submitted)
///   and marks the next prompt as one the developer may have typed.
/// * Ctrl-C, or the Escape key while the agent is `Waiting`, aborts the turn:
///   the machine goes `Idle`, parked permission writers for the session are
///   evicted (each reported as expired), and `agent-state-changed` is emitted.
pub(crate) fn before_keystrokes<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppHandleState,
    session_id: &str,
    keystrokes: Keystrokes,
) -> Result<(), String> {
    if keystrokes.submit {
        let mut agents = state
            .agents
            .lock()
            .map_err(|e| format!("agent registry lock: {e}"))?;
        let _ = agents.arm_activity_for_submit(session_id);
        // The developer's own Enter: only a prompt submitted with it can be
        // theirs (`raum_core::provenance`).
        let _ = agents.note_developer_enter(session_id);
    }
    if !keystrokes.interrupt && !keystrokes.escape {
        return Ok(());
    }
    let change = {
        let mut agents = state
            .agents
            .lock()
            .map_err(|e| format!("agent registry lock: {e}"))?;
        if !keystrokes.aborts(agents.state_for(session_id)) {
            return Ok(());
        }
        agents.abort_session(session_id)
    };
    let Some(change) = change else {
        return Ok(());
    };
    // Evict any parked permission writers for this session so a stale
    // `PendingRequest` can't match a future reply — and tell the webview
    // about each one. The deadline sweeper only reports requests that are
    // still parked, so an eviction that stays silent here leaves the
    // request's Allow/Deny row in the UI for good: it resurfaces, ahead of
    // the live one, the next time the session asks for something.
    let evicted = state
        .event_socket
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|h| h.pending.evict_session(session_id)))
        .unwrap_or_default();
    if !evicted.is_empty() {
        tracing::debug!(
            session_id = %session_id,
            evicted = evicted.len(),
            "abort evicted parked permission writers",
        );
    }
    for key in &evicted {
        crate::commands::permission::emit_permission_expired(
            app,
            key.session_id.as_deref(),
            &key.request_id,
        );
    }
    if let Err(e) = app.emit("agent-state-changed", &change) {
        tracing::warn!(error = %e, "agent-state-changed emit on abort failed");
    }
    Ok(())
}

/// The keys in a run of terminal input that matter to the agent state
/// machine. Input is read key by key, as a terminal encodes them:
///
/// * a control byte is its key: CR or LF is Enter, `0x03` is Ctrl-C;
/// * ESC alone (last byte, or followed by another ESC) is the Escape key;
///   ESC before anything else starts a longer key and is not Escape — CSI
///   (`ESC [`: arrows, function keys, mouse and focus reports), SS3
///   (`ESC O` and a final byte), or a meta-prefixed key (Option+Left
///   `ESC b`; Shift+Enter `ESC CR`, whose CR still counts as Enter, as it
///   always has);
/// * keys a program asked to receive as escape codes count as the keys they
///   are: the kitty keyboard protocol (`CSI 27 u` Escape, `CSI 99;5 u`
///   Ctrl-C, `CSI 13 u` Enter; key releases ignored; on a non-Latin layout
///   the base-layout key, so `CSI 1089::99;5 u` — Ctrl and the Cyrillic `с`
///   on the C key — is Ctrl-C) and xterm's modifyOtherKeys
///   (`CSI 27;5;99 ~`). A native terminal sends these when the program
///   enables them;
/// * mouse reports (SGR and X10, whose three raw coordinate bytes are
///   skipped) and focus reports are no keys at all;
/// * a bracketed paste (`CSI 200~ … CSI 201~`) is text, not keystrokes: a
///   pasted line break or `0x03` is not Enter or Ctrl-C. [`Keystrokes::read`]
///   sees one run; a paste split across runs (the native terminal writes its
///   markers and text separately) is read by a [`KeyReader`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Keystrokes {
    /// Enter.
    pub(crate) submit: bool,
    /// Ctrl-C.
    pub(crate) interrupt: bool,
    /// The Escape key.
    pub(crate) escape: bool,
}

/// Kitty modifier bits for caps lock and num lock, which do not change a key.
const LOCK_MODIFIERS: u32 = 64 | 128;
const CTRL_MODIFIER: u32 = 4;
/// The marker that ends a bracketed paste.
const PASTE_END: &[u8] = b"\x1b[201~";

/// Where reading a run of input stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// At its end: everything in it was read.
    End,
    /// At the escape sequence starting at this index, which the end of the
    /// run cuts off.
    Cut(usize),
    /// Inside a bracketed paste whose end marker has not come; the run's
    /// last `n` bytes may be the start of that marker.
    InPaste(usize),
}

/// How a CSI sequence ended.
enum Csi {
    /// Reading continues at this index.
    Next(usize),
    /// A bracketed paste starts; its text begins at this index.
    Paste(usize),
    /// The end of the run cuts the sequence off.
    Cut,
}

impl Keystrokes {
    /// Read one run of input on its own — one `terminal_send_keys` call.
    /// Nothing is carried over: a cut-off sequence counts as no key and an
    /// unterminated paste as text to the end of the run.
    pub(crate) fn read(keys: &[u8]) -> Self {
        let mut out = Self::default();
        out.scan(keys, false);
        out
    }

    /// Read `keys`, which start inside a bracketed paste when `in_paste`;
    /// returns where reading stopped.
    fn scan(&mut self, keys: &[u8], in_paste: bool) -> Stop {
        let mut i = 0;
        if in_paste {
            match paste_end(keys, 0) {
                Ok(next) => i = next,
                Err(partial) => return Stop::InPaste(partial),
            }
        }
        while i < keys.len() {
            match keys[i] {
                0x03 => {
                    self.interrupt = true;
                    i += 1;
                }
                b'\r' | b'\n' => {
                    self.submit = true;
                    i += 1;
                }
                0x1b => match keys.get(i + 1) {
                    None | Some(0x1b) => {
                        self.escape = true;
                        i += 1;
                    }
                    Some(b'[') => match self.csi(keys, i + 2) {
                        Csi::Next(next) => i = next,
                        Csi::Paste(text) => match paste_end(keys, text) {
                            Ok(next) => i = next,
                            Err(partial) => return Stop::InPaste(partial),
                        },
                        Csi::Cut => return Stop::Cut(i),
                    },
                    // SS3: ESC O and one final byte. Anything else after
                    // `ESC O` (a control byte) makes it a meta-prefixed `O`.
                    Some(b'O') => match keys.get(i + 2) {
                        None => return Stop::Cut(i),
                        Some(final_byte) if (0x40..=0x7e).contains(final_byte) => i += 3,
                        Some(_) => i += 2,
                    },
                    // A meta-prefixed key: the key itself follows.
                    Some(_) => i += 1,
                },
                _ => i += 1,
            }
        }
        Stop::End
    }

    /// Read the CSI sequence whose parameters start at `start`.
    fn csi(&mut self, keys: &[u8], start: usize) -> Csi {
        let mut j = start;
        while j < keys.len() && (0x30..=0x3f).contains(&keys[j]) {
            j += 1;
        }
        let params = &keys[start..j];
        while j < keys.len() && (0x20..=0x2f).contains(&keys[j]) {
            j += 1;
        }
        let Some(&last) = keys.get(j) else {
            return Csi::Cut;
        };
        if !(0x40..=0x7e).contains(&last) {
            // Not a sequence after all (a control byte inside it is that
            // control): read on from that byte.
            return Csi::Next(j);
        }
        let end = j + 1;
        match (params, last) {
            // Bracketed paste: its text follows.
            (b"200", b'~') => Csi::Paste(end),
            // X10 mouse report: three raw bytes follow, each at least 0x20
            // (32 plus a button or a coordinate). A control byte among them
            // means it was no report: read on from that byte.
            (b"", b'M') => {
                let raw = &keys[end..keys.len().min(end + 3)];
                match raw.iter().position(|&b| b < 0x20) {
                    Some(at) => Csi::Next(end + at),
                    None if raw.len() < 3 => Csi::Cut,
                    None => Csi::Next(end + 3),
                }
            }
            // Kitty keyboard protocol: key[:alternates];modifiers[:event].
            (_, b'u') => {
                let mut fields = params.split(|&b| b == b';');
                let code = fields.next().and_then(kitty_key);
                let mut modifier = fields
                    .next()
                    .map(|f| f.split(|&b| b == b':'))
                    .into_iter()
                    .flatten();
                let mods = modifier.next().and_then(number).unwrap_or(1);
                let event = modifier.next().and_then(number).unwrap_or(1);
                // 3: a key release.
                if let Some(code) = code.filter(|_| event != 3) {
                    self.key(code, mods);
                }
                Csi::Next(end)
            }
            // xterm modifyOtherKeys: 27;modifiers;code ~.
            (_, b'~') => {
                let mut fields = params.split(|&b| b == b';').map(number);
                if let (Some(Some(27)), Some(Some(mods)), Some(Some(code))) =
                    (fields.next(), fields.next(), fields.next())
                {
                    self.key(code, mods);
                }
                Csi::Next(end)
            }
            _ => Csi::Next(end),
        }
    }

    /// One key given as a code point and a kitty/xterm modifier value
    /// (1 + bit mask: shift 1, alt 2, ctrl 4, …).
    fn key(&mut self, code: u32, mods: u32) {
        let held = mods.saturating_sub(1) & !LOCK_MODIFIERS;
        match code {
            13 => self.submit = true,
            27 if held == 0 => self.escape = true,
            99 | 67 if held == CTRL_MODIFIER => self.interrupt = true,
            _ => {}
        }
    }

    /// Whether these keys abort the agent's turn: Ctrl-C always; Escape only
    /// while it is `Waiting`. In `Working`, Escape is overloaded
    /// (menu-dismiss, vim, slash-menu cancel) and would demote the session
    /// back to `Idle` all the time, so it goes to the harness unremarked.
    pub(crate) fn aborts(self, state: Option<AgentState>) -> bool {
        self.interrupt || (self.escape && matches!(state, Some(AgentState::Waiting)))
    }
}

/// The end of the bracketed paste whose text starts at `from`: `Ok` with
/// the index just past its end marker, or `Err(n)` when the run has none —
/// its last `n` bytes (inside the text) may start one.
fn paste_end(keys: &[u8], from: usize) -> Result<usize, usize> {
    let text = &keys[from..];
    if let Some(at) = text
        .windows(PASTE_END.len())
        .position(|window| window == PASTE_END)
    {
        return Ok(from + at + PASTE_END.len());
    }
    Err((1..PASTE_END.len())
        .rev()
        .find(|&n| text.ends_with(&PASTE_END[..n]))
        .unwrap_or(0))
}

/// The key a kitty key field names (`code[:shifted[:base]]`). The code is
/// the key as the active layout types it, lower case; on a non-Latin layout
/// (a code past ASCII) a shortcut is the base-layout key — the key in the
/// same place on a US layout — which is how programs match Ctrl+C there.
/// An ASCII code is the key itself: Dvorak's C key is `c` wherever it sits.
fn kitty_key(field: &[u8]) -> Option<u32> {
    let mut parts = field.split(|&b| b == b':');
    let code = number(parts.next()?)?;
    let base = parts.nth(1).and_then(number);
    Some(base.filter(|_| code > 0x7f).unwrap_or(code))
}

fn number(digits: &[u8]) -> Option<u32> {
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// How long the pieces of one paste or one escape sequence may take to
/// arrive after one another; see [`KeyReader`].
const PIECE_GAP: Duration = Duration::from_secs(1);
/// Longest cut-off escape sequence carried into the next run.
const CARRY_MAX: usize = 256;

/// The gap allowed before a run of `len` bytes: [`PIECE_GAP`], plus a
/// millisecond per KiB in it — that gap includes encoding and decoding the
/// run itself on the main thread, a while for a pasted megabyte.
fn piece_gap(len: usize) -> Duration {
    PIECE_GAP + Duration::from_millis(u64::try_from(len / 1024).unwrap_or(u64::MAX))
}

/// Reads one session's input across the runs it arrives in — the native
/// terminal's path, where each write the terminal makes is its own `input`
/// event. Ghostty writes a paste as three: `CSI 200~`, the text, `CSI 201~`.
/// Read one by one, the text would be typed keys: a pasted line break Enter
/// (a false Working state, then a false attention notification), a pasted
/// `0x03` or ESC an abort. So the reader keeps, per session:
///
/// * whether it is inside a bracketed paste, until the end marker comes;
/// * a carry: the cut-off tail of the last run, read again in front of the
///   next one — an escape sequence without its final byte (CSI, kitty keys,
///   SS3, an X10 mouse report short of its three raw bytes), or, inside a
///   paste, the bytes that may start the end marker. At most [`CARRY_MAX`]
///   bytes: a longer cut-off sequence is dropped, as [`Keystrokes::read`]
///   drops one. A control byte inside a carried sequence still counts as
///   its key (the sequence ends there), so a carried prefix such as
///   Option+`[` (`ESC [`) cannot swallow a Ctrl-C or Enter that follows.
///
/// A lone ESC that ends a run is the Escape key, read at once: a terminal
/// writes each key's encoding whole, and waiting for the next run to tell
/// ESC from the start of a sequence would hold the Escape key back until
/// the user types again — when Escape is what dismisses a parked
/// permission prompt.
///
/// **Recovery.** A terminal writes a paste's pieces back to back (Ghostty
/// queues all three in one call), so they arrive within milliseconds. A run
/// that arrives more than [`piece_gap`] after the previous one ends an open
/// paste and drops the carry before it is read. If an end marker is ever
/// lost, the session therefore ignores keys only until the user pauses for
/// a second; the next Ctrl-C counts again, instead of waiting for a `CSI
/// 201~` that may never come. A size bound alone would not do that — a lost
/// marker after a short paste would leave Ctrl-C ignored until megabytes
/// had been typed. No timer is needed: the gap is checked when the next run
/// arrives, the only time it matters.
#[derive(Debug, Default)]
pub(crate) struct KeyReader {
    /// Inside a bracketed paste whose end marker has not come yet.
    in_paste: bool,
    /// The cut-off tail of the last run.
    carry: Vec<u8>,
    /// When the last run arrived.
    last: Option<Instant>,
}

impl KeyReader {
    /// Read `run`, which arrived at `at` (stamped on arrival, not when its
    /// turn to be written comes): the keys in it, with whatever the last
    /// run left open.
    pub(crate) fn read(&mut self, run: &[u8], at: Instant) -> Keystrokes {
        let stale = self
            .last
            .is_some_and(|last| at.saturating_duration_since(last) > piece_gap(run.len()));
        if stale {
            if self.in_paste {
                tracing::debug!("input: a bracketed paste never ended; reading keys again");
            }
            self.in_paste = false;
            self.carry.clear();
        }
        self.last = Some(at);
        let keys: Cow<'_, [u8]> = if self.carry.is_empty() {
            Cow::Borrowed(run)
        } else {
            let mut joined = std::mem::take(&mut self.carry);
            joined.extend_from_slice(run);
            Cow::Owned(joined)
        };
        let mut out = Keystrokes::default();
        let stop = out.scan(&keys, self.in_paste);
        self.in_paste = matches!(stop, Stop::InPaste(_));
        match stop {
            Stop::Cut(from) if keys.len() - from <= CARRY_MAX => {
                self.carry.extend_from_slice(&keys[from..]);
            }
            Stop::InPaste(partial) => {
                self.carry.extend_from_slice(&keys[keys.len() - partial..]);
            }
            // Read to the end, or a cut-off sequence too long to carry.
            Stop::End | Stop::Cut(_) => {}
        }
        out
    }
}

/// Insert one or more file paths into a pane as a *paste event*, not a run of
/// keystrokes. This is how drag-and-drop lands — harnesses like Claude Code /
/// Codex / OpenCode detect the bracketed-paste envelope tmux wraps around the
/// payload and materialise an attachment (or `@path` reference); plain shells
/// still see ordinary characters they can edit before pressing Enter.
///
/// `mode`:
///   * `"harness"` — caller reports the pane is running a harness that treats
///     bracketed pastes specially (Claude Code, Codex, OpenCode). We send the
///     raw absolute paths space-joined, no shell quoting, no trailing space:
///     the harness re-parses the paste as an attachment list and backslash /
///     quote escapes would be inserted literally (anthropics/claude-code
///     #16532, #4705).
///   * `"shell"` — plain shell prompt. Each path backslash-escaped
///     ([`shell_escape_path`], the same in bash, zsh, sh and fish) + trailing
///     space so the user can hit Enter safely.
///
/// In both cases we request bracketed-paste wrapping from tmux via
/// `paste-buffer -p`; tmux only actually emits the CSIs when the inner app
/// has enabled DECSET 2004, so this is a no-op for a shell that hasn't
/// opted in.
///
/// A path with a control or format character in it is not pasted (see
/// [`is_pasteable_path`]): the others are, and the command then fails with
/// an `invalid:` error that names each one left out. More than
/// [`MAX_DROPPED_PATHS`] paths are refused whole (`invalid:`), nothing pasted.
#[tauri::command]
pub async fn terminal_paste_paths(
    state: tauri::State<'_, AppHandleState>,
    session_id: String,
    paths: Vec<String>,
    mode: String,
) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    if let Some(error) = too_many_paths_error(paths.len()) {
        return Err(error);
    }
    // Look up the pane under the registry lock without holding it across the
    // blocking tmux fork+exec.
    let exists = {
        let reg = state
            .terminals
            .lock()
            .map_err(|e| format!("terminals lock: {e}"))?;
        reg.get_bridge(&session_id).is_some()
    };
    if !exists {
        return Err("not-found".to_string());
    }
    let payload = format_paste_payload(&paths, &mode);
    if !payload.is_empty() {
        // One drop at a time: a paste is two tmux calls (load the buffer,
        // paste it) on a buffer named after the session, so two at once on
        // one session would paste one payload twice and lose the other.
        let _one_at_a_time = DROP_PASTE.lock().await;
        let tmux = state.tmux.clone();
        let buffer_name = format!("raum-drop-{session_id}");
        let target = session_id.clone();
        tokio::task::spawn_blocking(move || {
            tmux.paste_into_pane(&target, &buffer_name, payload.as_bytes(), true)
        })
        .await
        .map_err(|e| format!("spawn_blocking join: {e}"))?
        .map_err(|e| format!("tmux paste: {e}"))?;
    }
    unpasteable_paths_error(&paths).map_or(Ok(()), Err)
}

/// Serializes [`terminal_paste_paths`]'s tmux calls (drops are rare and
/// quick; one lock for every session keeps it simple).
static DROP_PASTE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Whether a dropped path may be pasted: it has no control character in it
/// (C0 — ESC, CR, LF, NUL, tab … — DEL or C1). tmux puts a paste between
/// `ESC[200~` and `ESC[201~` and does not filter what is inside, so a file
/// named `x` ESC`[201~` CR `rm -rf ~` CR would end the paste early and the
/// rest would be typed into the agent or shell as keys — and a drop on a
/// native pane comes here too. Escaping cannot fix that in both modes:
/// `"harness"` sends paths raw (a harness inserts quotes and backslashes
/// literally), and in `"shell"` an escaped CR is still a keystroke to the
/// line editor; `$'…'` quoting would hold, but not in every shell (fish,
/// dash). Such names do not come from people, so the path is refused.
///
/// So are Unicode format characters ([`is_format_char`]: bidi overrides and
/// isolates, zero-width characters), which can make the pasted line read
/// differently from what runs, and U+FFFD: the name reached us lossily
/// decoded from bytes that are not UTF-8, so it would name another file.
fn is_pasteable_path(path: &str) -> bool {
    !path
        .chars()
        .any(|c| c.is_control() || is_format_char(c) || c == char::REPLACEMENT_CHARACTER)
}

/// Unicode format characters (general category Cf) that change how a line
/// reads without being visible: soft hyphen, the Arabic letter mark, the
/// Mongolian vowel separator, zero-width spaces and joiners, the bidi marks,
/// embeddings, overrides and isolates, invisible operators, the BOM,
/// interlinear annotation marks and tag characters.
fn is_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{600}'..='\u{605}'
            | '\u{61c}'
            | '\u{6dd}'
            | '\u{70f}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{110bd}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
    )
}

/// Most files [`terminal_paste_paths`] takes from one drop: more would paste
/// megabytes into a prompt. Past it the drop is refused whole.
pub(crate) const MAX_DROPPED_PATHS: usize = 200;

/// The `invalid:` error for a drop of `count` files, when that is more than
/// [`MAX_DROPPED_PATHS`].
fn too_many_paths_error(count: usize) -> Option<String> {
    (count > MAX_DROPPED_PATHS).then(|| {
        format!("invalid: not pasted, {count} files at once (at most {MAX_DROPPED_PATHS})")
    })
}

/// The `invalid:` error naming the paths [`terminal_paste_paths`] left out,
/// or `None` when it pasted them all. Paths are shown escaped (`\u{1b}`).
fn unpasteable_paths_error(paths: &[String]) -> Option<String> {
    let refused: Vec<String> = paths
        .iter()
        .filter(|path| !is_pasteable_path(path))
        .map(|path| format!("{path:?}"))
        .collect();
    (!refused.is_empty()).then(|| {
        format!(
            "invalid: not pasted, a control or format character in the path could change what is typed: {}",
            refused.join(", ")
        )
    })
}

/// Render the drop payload according to the active pane's paste mode. The
/// logic is pulled out for unit-testability — no tmux calls involved. Paths
/// that may not be pasted ([`is_pasteable_path`]) are left out, in either
/// mode; with none left the payload is empty.
#[must_use]
pub(crate) fn format_paste_payload(paths: &[String], mode: &str) -> String {
    let paths: Vec<&str> = paths
        .iter()
        .map(String::as_str)
        .filter(|path| is_pasteable_path(path))
        .collect();
    if paths.is_empty() {
        return String::new();
    }
    match mode {
        "harness" => paths.join(" "),
        // Shell quoting for anything else. Unknown modes fall through to shell
        // semantics — the safer of the two, since dropping an escaped path
        // into a shell is always fine.
        _ => {
            let mut out = paths
                .iter()
                .map(|path| shell_escape_path(path))
                .collect::<Vec<_>>()
                .join(" ");
            // Trailing space so the user's next keystroke doesn't glue onto
            // the path.
            out.push(' ');
            out
        }
    }
}

/// `path` as one shell word that reads the same in bash, zsh, sh (dash) and
/// fish: a backslash before every character outside `[A-Za-z0-9_./-]`, and
/// no quotes. Shell panes run whatever the user's login shell is, and the
/// quoting rules differ: in fish, `\'` and `\\` are escapes inside single
/// quotes, so POSIX `'…'\''…'` lets a crafted name (`a\'; rm -rf ~ #`)
/// close the quote early. Outside quotes, a backslash before punctuation,
/// a space or a non-ASCII character makes it literal in all four. Never
/// before a letter or a digit (fish's `\n`, `\e`, `\x41`, `\101` are
/// escapes) — those, with `_ . / -`, are passed as they are, and none of
/// them is special anywhere in a word that starts with `/`. Callers refuse
/// control and format characters first ([`is_pasteable_path`]): a
/// backslash before a newline is a line continuation, not a newline.
fn shell_escape_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() * 2);
    for c in path.chars() {
        if !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-')) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(keys: &[u8]) -> Keystrokes {
        Keystrokes::read(keys)
    }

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
    const ESCAPE: Keystrokes = Keystrokes {
        submit: false,
        interrupt: false,
        escape: true,
    };
    const NOTHING: Keystrokes = Keystrokes {
        submit: false,
        interrupt: false,
        escape: false,
    };

    /// What a terminal sends by default (Ghostty and xterm.js alike).
    #[test]
    fn legacy_keys() {
        assert_eq!(read(b"\r"), ENTER);
        assert_eq!(read(b"\n"), ENTER);
        assert_eq!(read(b"\x03"), CTRL_C);
        assert_eq!(read(b"\x1b"), ESCAPE);
        assert_eq!(read(b"hello"), NOTHING);
        assert_eq!(read(b""), NOTHING);
        // Arrow keys, SS3 keys, Delete, meta chords: no Escape key.
        for key in [&b"\x1b[A"[..], b"\x1bOA", b"\x1b[3~", b"\x1bb", b"\x1b\x7f"] {
            assert_eq!(read(key), NOTHING, "{key:?}");
        }
        // Shift+Enter as the harness panes send it (ESC CR): still Enter, as
        // it always was, and not Escape.
        assert_eq!(read(b"\x1b\r"), ENTER);
    }

    /// Input can arrive batched: every key in it counts.
    #[test]
    fn batched_keys() {
        assert_eq!(read(b"ls -la\r"), ENTER);
        assert_eq!(
            read(b"abc\x03\r"),
            Keystrokes {
                submit: true,
                interrupt: true,
                escape: false
            }
        );
        assert_eq!(read(b"\x1b\x1b"), ESCAPE, "two Escape presses");
        assert_eq!(read(b"q\x1b"), ESCAPE);
        assert_eq!(read(b"\x1b[A\x1b"), ESCAPE, "an arrow, then Escape");
    }

    /// Focus reports (sent on every focus change) and mouse reports are not
    /// keys: they must never abort a parked permission request.
    #[test]
    fn reports_are_not_keys() {
        for report in [
            &b"\x1b[I"[..],
            b"\x1b[O",
            b"\x1b[<0;12;5M",
            b"\x1b[<0;12;5m",
            b"\x1b[<64;3;3M",
            // X10: three raw bytes after `CSI M`.
            b"\x1b[M #!",
            b"\x1b[M`!!",
        ] {
            assert_eq!(read(report), NOTHING, "{report:?}");
        }
        // A key right after a report still counts.
        assert_eq!(read(b"\x1b[M #!\r"), ENTER);
        assert_eq!(read(b"\x1b[I\x1b"), ESCAPE);
    }

    /// A program can ask the native terminal for the kitty keyboard
    /// protocol; Escape, Ctrl-C and Enter then arrive as `CSI … u`.
    #[test]
    fn kitty_keyboard_protocol() {
        assert_eq!(read(b"\x1b[27u"), ESCAPE);
        assert_eq!(read(b"\x1b[27;1u"), ESCAPE);
        assert_eq!(read(b"\x1b[27;1:1u"), ESCAPE, "press event");
        assert_eq!(read(b"\x1b[27;1:3u"), NOTHING, "release event");
        assert_eq!(read(b"\x1b[27;5u"), NOTHING, "Ctrl+Escape is not Escape");
        assert_eq!(read(b"\x1b[99;5u"), CTRL_C);
        assert_eq!(read(b"\x1b[99;5:2u"), CTRL_C, "repeat");
        assert_eq!(read(b"\x1b[99;69u"), CTRL_C, "with caps lock on");
        assert_eq!(read(b"\x1b[99;6u"), NOTHING, "Ctrl+Shift+C");
        assert_eq!(read(b"\x1b[99u"), NOTHING, "a plain c");
        assert_eq!(read(b"\x1b[13u"), ENTER);
        assert_eq!(read(b"\x1b[13;2u"), ENTER, "Shift+Enter, as ESC CR counts");
        assert_eq!(read(b"\x1b[97;5u"), NOTHING, "Ctrl+A");
        // A query answer the program sees, not a key.
        assert_eq!(read(b"\x1b[?1u"), NOTHING);
    }

    /// xterm's modifyOtherKeys encoding, which a program can ask for too.
    #[test]
    fn modify_other_keys() {
        assert_eq!(read(b"\x1b[27;5;99~"), CTRL_C);
        assert_eq!(read(b"\x1b[27;2;13~"), ENTER);
        assert_eq!(read(b"\x1b[27;5;97~"), NOTHING);
        assert_eq!(read(b"\x1b[15~"), NOTHING, "F5");
    }

    /// Pasted text is not typed keys: its line breaks and control bytes
    /// neither submit nor abort.
    #[test]
    fn a_bracketed_paste_is_text() {
        assert_eq!(
            read(b"\x1b[200~line one\rline two\x03\x1b\x1b[201~"),
            NOTHING
        );
        assert_eq!(read(b"\x1b[200~text\x1b[201~\r"), ENTER, "Enter after it");
        assert_eq!(read(b"\x1b[200~cut off\r"), NOTHING, "unterminated");
    }

    #[test]
    fn escape_aborts_only_while_waiting_and_ctrl_c_always() {
        use raum_core::agent::AgentState::{Idle, Waiting, Working};
        assert!(ESCAPE.aborts(Some(Waiting)));
        for state in [Some(Working), Some(Idle), None] {
            assert!(!ESCAPE.aborts(state));
            assert!(CTRL_C.aborts(state));
        }
        assert!(CTRL_C.aborts(Some(Waiting)));
        assert!(!ENTER.aborts(Some(Waiting)));
        assert!(!NOTHING.aborts(Some(Waiting)));
    }

    /// Cut-off sequences never panic or loop, and a control key right after
    /// one still counts — read whole, or carried into the next run.
    #[test]
    fn truncated_input_is_safe() {
        for keys in [
            &b"\x1b["[..],
            b"\x1b[27",
            b"\x1b[200",
            b"\x1bO",
            b"\x1b[M",
            b"\x1b[M ",
        ] {
            assert_eq!(read(keys), NOTHING, "{keys:?}");
            let mut reader = KeyReader::default();
            let at = Instant::now();
            assert_eq!(reader.read(keys, at), NOTHING, "{keys:?}");
            assert_eq!(reader.read(b"\x03", at), CTRL_C, "{keys:?} then Ctrl-C");
        }
    }

    /// The kitty protocol on a non-Latin layout: Ctrl and the key in C's
    /// place report the layout's own letter plus the base-layout key `c`.
    #[test]
    fn kitty_keys_on_other_layouts() {
        // Russian: Ctrl+с (U+0441) on the C key.
        assert_eq!(read(b"\x1b[1089::99;5u"), CTRL_C);
        assert_eq!(
            read(b"\x1b[1089:1057:99;5u"),
            CTRL_C,
            "with the shifted key"
        );
        assert_eq!(read(b"\x1b[1089::99;69u"), CTRL_C, "with caps lock on");
        assert_eq!(read(b"\x1b[1089::99;5:3u"), NOTHING, "release");
        assert_eq!(read(b"\x1b[1089::99u"), NOTHING, "a plain с");
        assert_eq!(read(b"\x1b[1089::99;6u"), NOTHING, "Ctrl+Shift+С");
        assert_eq!(read(b"\x1b[1094::119;5u"), NOTHING, "Ctrl+ц, the W key");
        // Without the base-layout field there is nothing to tell it by.
        assert_eq!(read(b"\x1b[1089;5u"), NOTHING);
        // Dvorak: the key typing `c` is Ctrl-C wherever it sits; the key in
        // C's place types `j`, and Ctrl+J is what the program gets.
        assert_eq!(read(b"\x1b[99::105;5u"), CTRL_C);
        assert_eq!(read(b"\x1b[106::99;5u"), NOTHING);
        // Escape and Enter are functional keys: the same code on every
        // layout, alternates or not.
        for (keys, want) in [
            (&b"\x1b[27u"[..], ESCAPE),
            (&b"\x1b[27::27u"[..], ESCAPE),
            (&b"\x1b[13u"[..], ENTER),
            (&b"\x1b[13::13;1u"[..], ENTER),
            (&b"\x1b[13::13;3u"[..], ENTER),
        ] {
            assert_eq!(read(keys), want, "{keys:?}");
        }
        // modifyOtherKeys has no base-layout field: a Cyrillic letter stays
        // itself.
        assert_eq!(read(b"\x1b[27;5;1089~"), NOTHING);
    }

    /// `terminal_send_keys` reads each run on its own: nothing carries over
    /// from one call to the next.
    #[test]
    fn the_web_reader_keeps_no_state() {
        assert_eq!(read(b"\x1b[200~"), NOTHING);
        assert_eq!(read(b"line\r"), ENTER);
        assert_eq!(read(b"\x1b[201~"), NOTHING);
    }

    /// Union of the keys in several runs.
    fn either(runs: &[Keystrokes]) -> Keystrokes {
        runs.iter().fold(NOTHING, |all, keys| Keystrokes {
            submit: all.submit || keys.submit,
            interrupt: all.interrupt || keys.interrupt,
            escape: all.escape || keys.escape,
        })
    }

    /// Feed `runs` to one reader, a millisecond apart; the keys of each.
    fn read_runs(runs: &[&[u8]]) -> Vec<Keystrokes> {
        let mut reader = KeyReader::default();
        let start = Instant::now();
        (0u64..)
            .zip(runs)
            .map(|(n, run)| reader.read(run, start + Duration::from_millis(n)))
            .collect()
    }

    /// Ghostty writes a paste as three writes — three `input` events. The
    /// pasted text is not typed keys, whatever is in it.
    #[test]
    fn a_paste_split_across_runs_is_text() {
        let keys = read_runs(&[
            b"\x1b[200~",
            b"line one\rline two\n\x03\x1b\x1b[A",
            b"\x1b[201~",
            b"\r",
        ]);
        assert_eq!(keys, [NOTHING, NOTHING, NOTHING, ENTER]);
        // The text itself split further, and a key after the paste.
        let keys = read_runs(&[b"\x1b[200~", b"a\r", b"b\x03", b"\x1b[201~", b"\x03"]);
        assert_eq!(keys, [NOTHING, NOTHING, NOTHING, NOTHING, CTRL_C]);
        // The end marker and a key in one run.
        let keys = read_runs(&[b"\x1b[200~", b"x\r", b"\x1b[201~\x1b"]);
        assert_eq!(keys, [NOTHING, NOTHING, ESCAPE]);
    }

    /// Either marker cut anywhere still opens or closes the paste.
    #[test]
    fn a_paste_marker_split_anywhere() {
        let end: &[u8] = b"\x1b[201~";
        for cut in 1..end.len() {
            let mut text = b"pasted\r".to_vec();
            text.extend_from_slice(&end[..cut]);
            let mut tail = end[cut..].to_vec();
            tail.push(b'\r');
            let keys = read_runs(&[b"\x1b[200~", &text, &tail]);
            assert_eq!(keys, [NOTHING, NOTHING, ENTER], "end marker cut at {cut}");
        }
        let start: &[u8] = b"\x1b[200~";
        for cut in 2..start.len() {
            let mut text = start[cut..].to_vec();
            text.extend_from_slice(b"pasted\r\x03");
            let keys = read_runs(&[&start[..cut], &text, b"\x1b[201~", b"\r"]);
            assert_eq!(
                keys,
                [NOTHING, NOTHING, NOTHING, ENTER],
                "start cut at {cut}"
            );
        }
    }

    /// An escape sequence cut across runs reads as it does whole — split
    /// after `ESC [` or later. (A run that ends in a lone ESC is the Escape
    /// key: `a_lone_escape_ending_a_run_is_the_escape_key`.)
    #[test]
    fn an_escape_sequence_split_across_runs() {
        for sequence in [
            &b"\x1b[99;5u"[..],
            b"\x1b[1089::99;5u",
            b"\x1b[27u",
            b"\x1b[27;1:1u",
            b"\x1b[27;1:3u",
            b"\x1b[13;2u",
            b"\x1b[27;5;99~",
            b"\x1b[I",
            b"\x1b[<0;12;5M",
            b"\x1b[M #!",
            b"\x1b[3~",
            b"\x1bOA",
        ] {
            let whole = read(sequence);
            for cut in 2..sequence.len() {
                let keys = read_runs(&[&sequence[..cut], &sequence[cut..]]);
                assert_eq!(keys[0], NOTHING, "{sequence:?} cut at {cut}");
                assert_eq!(either(&keys), whole, "{sequence:?} cut at {cut}");
            }
        }
    }

    #[test]
    fn a_lone_escape_ending_a_run_is_the_escape_key() {
        assert_eq!(read_runs(&[b"\x1b"]), [ESCAPE]);
        assert_eq!(read_runs(&[b"q\x1b", b"\x1b"]), [ESCAPE, ESCAPE]);
    }

    /// A carried prefix that turns out to be a meta chord — Option+`[`
    /// (`ESC [`), Option+Shift+O (`ESC O`) — never hides the control key
    /// typed after it.
    #[test]
    fn a_carried_prefix_never_swallows_a_control_key() {
        assert_eq!(read_runs(&[b"\x1b[", b"\x03"]), [NOTHING, CTRL_C]);
        assert_eq!(read_runs(&[b"\x1b[", b"\r"]), [NOTHING, ENTER]);
        assert_eq!(read_runs(&[b"\x1b[", b"\x1b"]), [NOTHING, ESCAPE]);
        assert_eq!(
            read_runs(&[b"\x1b[", b"M", b"\x03"]),
            [NOTHING, NOTHING, CTRL_C]
        );
        assert_eq!(read_runs(&[b"\x1bO", b"\r"]), [NOTHING, ENTER]);
        assert_eq!(read(b"\x1bO\r"), ENTER, "the same within one run");
        assert_eq!(read(b"\x1b[M\x03"), CTRL_C, "no X10 report");
    }

    /// A paste whose end marker never comes: after a pause the next key
    /// counts again.
    #[test]
    fn an_unterminated_paste_ends_after_a_pause() {
        let mut reader = KeyReader::default();
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        assert_eq!(reader.read(b"\x1b[200~", ms(0)), NOTHING);
        assert_eq!(reader.read(b"text\r", ms(5)), NOTHING);
        assert_eq!(reader.read(b"\x03", ms(900)), NOTHING, "still pasting");
        assert_eq!(reader.read(b"\x03", ms(1_950)), CTRL_C, "after a pause");
        assert!(!reader.in_paste);
        assert_eq!(reader.read(b"\r", ms(1_960)), ENTER);
    }

    /// The gap allowed before a run grows with its size: decoding a big
    /// paste's text takes the main thread a while.
    #[test]
    fn a_big_paste_piece_gets_more_time() {
        let mut reader = KeyReader::default();
        let t0 = Instant::now();
        let mut text = vec![b'x'; 2 << 20];
        text.extend_from_slice(b"\r\x03");
        assert_eq!(reader.read(b"\x1b[200~", t0), NOTHING);
        let at = t0 + Duration::from_millis(2_500);
        assert_eq!(reader.read(&text, at), NOTHING);
        let at = at + Duration::from_millis(1);
        assert_eq!(reader.read(b"\x1b[201~\r", at), ENTER);
    }

    /// A cut-off sequence whose rest does not come in time is dropped.
    #[test]
    fn a_stale_carry_is_dropped() {
        let mut reader = KeyReader::default();
        let t0 = Instant::now();
        assert_eq!(reader.read(b"\x1b[99;", t0), NOTHING);
        assert_eq!(reader.read(b"5u", t0 + Duration::from_secs(2)), NOTHING);
        assert!(reader.carry.is_empty());
    }

    /// The carry never grows past its bound: not for an endless sequence,
    /// not for an endless paste (only a possible end-marker start is kept).
    #[test]
    fn the_carry_is_bounded() {
        let mut reader = KeyReader::default();
        let at = Instant::now();
        assert_eq!(reader.read(b"\x1b[", at), NOTHING);
        for _ in 0..10 {
            assert_eq!(reader.read(&[b'1'; 100], at), NOTHING);
            assert!(reader.carry.len() <= CARRY_MAX, "{}", reader.carry.len());
        }
        assert_eq!(reader.read(b"\x03", at), CTRL_C);

        let mut reader = KeyReader::default();
        assert_eq!(reader.read(b"\x1b[200~", at), NOTHING);
        for _ in 0..10 {
            assert_eq!(reader.read(&[b'y'; 4096], at), NOTHING);
            assert!(reader.carry.is_empty());
            assert_eq!(reader.read(b"\r\x1b[20", at), NOTHING);
            assert_eq!(reader.carry, b"\x1b[20");
        }
        assert!(reader.in_paste);
    }

    /// Paths with a control character are left out of the payload in both
    /// quoting modes; the others are pasted as before.
    #[test]
    fn paths_with_control_characters_are_not_pasted() {
        let ok = "/tmp/a b/ü 'q'.png".to_string();
        let bad = [
            "/tmp/x\x1b[201~\rrm -rf ~\r",
            "/tmp/line\nfeed",
            "/tmp/nul\0",
            "/tmp/tab\there",
            "/tmp/del\x7f",
            "/tmp/c1\u{9b}201~",
        ];
        let mut paths = vec![ok.clone()];
        paths.extend(bad.iter().map(|path| (*path).to_string()));
        let harness = format_paste_payload(&paths, "harness");
        assert_eq!(harness, ok);
        let shell = format_paste_payload(&paths, "shell");
        assert_eq!(shell, r"/tmp/a\ b/\ü\ \'q\'.png ");
        for payload in [&harness, &shell] {
            assert!(!payload.chars().any(char::is_control), "{payload:?}");
        }
        let bad: Vec<String> = bad.iter().map(|path| (*path).to_string()).collect();
        assert_eq!(format_paste_payload(&bad, "harness"), "");
        assert_eq!(format_paste_payload(&bad, "shell"), "");
    }

    /// The error names every refused path, escaped, and only those.
    #[test]
    fn refused_paths_are_named_escaped() {
        let paths = vec!["/tmp/fine.txt".to_string(), "/tmp/x\x1b[201~\r".to_string()];
        let error = unpasteable_paths_error(&paths).expect("an error");
        assert!(error.starts_with("invalid:"), "{error}");
        assert!(error.contains(r#""/tmp/x\u{1b}[201~\r""#), "{error}");
        assert!(!error.contains("fine.txt"), "{error}");
        assert!(!error.chars().any(char::is_control), "{error:?}");
        assert_eq!(unpasteable_paths_error(&paths[..1]), None);
    }

    /// Names that break one quoting or another (review 9, C1): fish's `\'`
    /// inside single quotes, a trailing backslash next to a second name,
    /// quotes, expansions, globs, comments, separators, non-ASCII, and a
    /// backslash before letters and digits (escapes in fish).
    const CRAFTED_NAMES: &[&str] = &[
        r"/tmp/a\'; echo INJECTED #",
        r"/tmp/x\",
        "/tmp/it's here",
        r#"/tmp/"dq" $HOME ${HOME} `echo INJECTED` $(echo INJECTED)"#,
        "/tmp/glob*?[a]{b,c}",
        "/tmp/~tilde #hash ;semi &amp |pipe <in >out (paren)",
        "/tmp/ü ñ 日本 😀",
        "/tmp/%percent ^caret !bang =eq +plus ,comma :colon @at",
        r"/tmp/fish\n\e\x41\101\cA\u00e9",
        "/tmp/-dash .dot _under",
    ];

    /// The escape, rule by rule: `[A-Za-z0-9_./-]` as is, a backslash before
    /// everything else, no quotes, never a backslash before a letter or digit.
    #[test]
    fn shell_escape_rules() {
        let table = [
            ("/tmp/plain-name_1.txt", "/tmp/plain-name_1.txt"),
            ("/tmp/a b", r"/tmp/a\ b"),
            ("/tmp/it's", r"/tmp/it\'s"),
            (r"/tmp/back\slash", r"/tmp/back\\slash"),
            (r"/tmp/x\", r"/tmp/x\\"),
            (r"/tmp/a\'; x #", r"/tmp/a\\\'\;\ x\ \#"),
            ("/tmp/$v`c`", r"/tmp/\$v\`c\`"),
            ("/tmp/*?[]{}", r"/tmp/\*\?\[\]\{\}"),
            ("/tmp/~#!", r"/tmp/\~\#\!"),
            ("/tmp/ü", r"/tmp/\ü"),
            (r"/tmp/\n\101", r"/tmp/\\n\\101"),
        ];
        for (name, escaped) in table {
            assert_eq!(shell_escape_path(name), escaped, "{name}");
        }
        for name in CRAFTED_NAMES {
            let escaped = shell_escape_path(name);
            let mut chars = escaped.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    let next = chars.next().expect("a backslash escapes something");
                    assert!(!next.is_ascii_alphanumeric(), "{escaped}");
                } else {
                    assert!(c.is_ascii_alphanumeric() || "_./-".contains(c), "{escaped}");
                }
            }
        }
    }

    /// Every shell on this machine reads each escaped name back as exactly
    /// one word, the name itself, and runs nothing (review 9, C1). A shell
    /// that is not installed, or cannot run `printf` here at all, is skipped
    /// (fish was not installed where this was written, and macOS 27's
    /// `/bin/ksh` crashes on any `-c`); the rules above hold it in fish.
    #[test]
    fn every_installed_shell_reads_the_names_back() {
        let shells: [(&str, &[&str]); 6] = [
            ("sh", &[]),
            ("bash", &["--norc", "--noprofile"]),
            ("zsh", &["-f"]),
            ("dash", &[]),
            ("ksh", &[]),
            ("fish", &["--no-config"]),
        ];
        let mut ran = 0;
        for (shell, flags) in shells {
            let Ok(binary) = which::which(shell) else {
                continue;
            };
            let works = std::process::Command::new(&binary)
                .args(flags)
                .args(["-c", "printf ok"])
                .output()
                .is_ok_and(|out| out.status.success() && out.stdout == b"ok");
            if !works {
                continue;
            }
            ran += 1;
            let paths: Vec<String> = CRAFTED_NAMES.iter().map(|n| (*n).to_string()).collect();
            let payload = format_paste_payload(&paths, "shell");
            let out = std::process::Command::new(&binary)
                .args(flags)
                .arg("-c")
                .arg(format!("printf '%s\\n' {payload}"))
                .env_remove("BASH_ENV")
                .env_remove("ENV")
                .env("HOME", "/nonexistent-raum-test-home")
                .current_dir("/")
                .output()
                .expect("run the shell");
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success(), "{shell}: {out:?}");
            assert!(
                !stdout.contains("INJECTED\n"),
                "{shell} ran something: {stdout}"
            );
            let words: Vec<&str> = stdout.lines().collect();
            assert_eq!(words, CRAFTED_NAMES, "{shell}");
        }
        assert!(ran >= 1, "no shell to run");
    }

    /// More files than a drop may paste are refused whole, before anything
    /// is looked up or typed.
    #[test]
    fn too_many_dropped_files_are_refused_whole() {
        assert_eq!(too_many_paths_error(1), None);
        assert_eq!(too_many_paths_error(MAX_DROPPED_PATHS), None);
        let error = too_many_paths_error(MAX_DROPPED_PATHS + 1).expect("refused");
        assert_eq!(
            error,
            "invalid: not pasted, 201 files at once (at most 200)"
        );
    }

    /// Bidi overrides, isolates, zero-width characters and a lossily decoded
    /// name are refused like control characters (review 9, C5).
    #[test]
    fn format_characters_and_lossy_names_are_not_pasted() {
        for bad in [
            "/tmp/invoice\u{202e}fdp.exe",
            "/tmp/a\u{2066}b\u{2069}",
            "/tmp/zero\u{200b}width",
            "/tmp/bom\u{feff}",
            "/tmp/lossy\u{fffd}name",
            "/tmp/tag\u{e0041}",
        ] {
            assert!(!is_pasteable_path(bad), "{bad:?}");
        }
        for good in ["/tmp/ü ñ 日本 😀", "/tmp/plain.txt", "/tmp/ﬁ ligature"] {
            assert!(is_pasteable_path(good), "{good:?}");
        }
        let paths = vec!["/tmp/ok".to_string(), "/tmp/x\u{202e}y".to_string()];
        assert_eq!(format_paste_payload(&paths, "shell"), "/tmp/ok ");
        let error = unpasteable_paths_error(&paths).expect("an error");
        assert!(error.contains(r#""/tmp/x\u{202e}y""#), "{error}");
    }
}
