//! Seeding a native grid terminal with its session's history (the pure part
//! of `native_term.rs`'s seed path; `native/PLAN.md`, wave 5, assignment K).
//!
//! A native terminal is fed by its session's bridge only from the moment it
//! is routed to the grid, so it starts without the scrollback and screen tmux
//! already holds. The seed is a byte stream that, written into the terminal,
//! replaces whatever it holds with tmux's history and screen, the cursor
//! where tmux has it, and the pane's modes. It must land between the bytes
//! the capture already contains and the ones it does not: the [`Gate`] holds
//! the route's live output while the capture is taken, then releases the
//! seed followed by exactly the held chunks that came after the cut.
//!
//! Lives beside `snapshot.rs` and is compiled as a child of `native_term`
//! (`#[path]`), so it exists only where the native grid does.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::time::Instant;

use raum_tmux::manager::PaneModes;

/// History rows above the screen a new terminal's first seed carries.
///
/// tmux keeps 100 000 rows per pane; a terminal starts with the newest
/// 10 000, as many as a reboot snapshot holds
/// (`native_snapshots::SNAPSHOT_HISTORY_LINES`). Deeper history
/// is loaded on demand (contract 8, [`History`]): scrolling to the top of the
/// terminal asks for [`HISTORY_STEP`] more rows at a time, up to what tmux
/// has. Starting shallow keeps an idle terminal's memory and its seed's cost
/// (captured on every terminal creation: un-parking, restart) at a tenth of
/// tmux's full history.
pub(super) const SEED_HISTORY_LINES: u32 = 10_000;

/// History rows one `history-request` adds to a terminal (contract 8).
pub(super) const HISTORY_STEP: u32 = 10_000;

/// Empties a terminal: full reset (RIS) — modes, charsets, scroll region,
/// primary screen — then scrollback and screen explicitly, cursor home.
/// Ghostty's RIS already clears scrollback; `CSI 3 J` makes that explicit
/// rather than relying on it. Synchronized output (DEC 2026) goes on right
/// after the reset (which would clear it) and off at the end of the seed
/// ([`END`]), so the renderer shows the old content or the seeded one,
/// never the blank or half-parsed state between.
const RESET: &[u8] = b"\x1bc\x1b[?2026h\x1b[3J\x1b[H\x1b[2J";
const END: &[u8] = b"\x1b[?2026l";

/// The bytes that make an empty-or-not terminal show what tmux shows.
///
/// `content` is a `capture-pane -p -e -J -S -N -E -` capture: one
/// LF-terminated line per logical row, the history first, the screen last.
/// Its rows are written CRLF-joined with no break after the last one, so in
/// a terminal of the pane's size the screen rows land exactly on the screen
/// and everything above scrolls into history. Then the SGR state is reset,
/// the modes restored, and the cursor placed.
pub(super) fn build_seed(modes: &PaneModes, content: &[u8]) -> Vec<u8> {
    // Exact for the rows (each LF gains a CR); a deep seed is tens of MB, so
    // no blanket doubling.
    let mut out = Vec::with_capacity(RESET.len() + content.len() + line_feeds(content) + 160);
    out.extend_from_slice(RESET);
    write_rows(&mut out, content);
    restore_modes(&mut out, modes);
    out.extend_from_slice(END);
    out
}

/// The older rows of a window taken in two phases (`capture_seed_head`), with
/// every line break as CRLF, ready to go in front of the rest
/// ([`build_seed_after`]). Converted before the hold, so only the rest is
/// converted while live output waits.
pub(super) fn crlf_rows(content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + line_feeds(content));
    let mut rest = content;
    while let Some(i) = rest.iter().position(|&b| b == b'\n') {
        out.extend_from_slice(&rest[..i]);
        out.extend_from_slice(b"\r\n");
        rest = &rest[i + 1..];
    }
    out.extend_from_slice(rest);
    out
}

/// [`build_seed`] for a window taken in two phases: `head` (the older rows,
/// already [`crlf_rows`]), then `content`, the rows after them. The same
/// bytes as [`build_seed`] of the two together.
pub(super) fn build_seed_after(modes: &PaneModes, head: &[u8], content: &[u8]) -> Vec<u8> {
    let mut out =
        Vec::with_capacity(RESET.len() + head.len() + content.len() + line_feeds(content) + 160);
    out.extend_from_slice(RESET);
    out.extend_from_slice(head);
    write_rows(&mut out, content);
    restore_modes(&mut out, modes);
    out.extend_from_slice(END);
    out
}

/// The seed of a pane on the alternate screen (a shell inside vim or less,
/// an alternate-screen harness): the terminal ends up as tmux has it, with
/// both screens, so leaving the program shows what it covered.
///
/// `normal` is the normal buffer (history, then the normal screen tmux saved
/// when the program switched), `frame` the program's visible frame, both as
/// [`build_seed`]'s `content`. The normal rows are written as a normal seed
/// writes them; the cursor goes where the normal screen had it when the
/// program switched (`modes.alternate_saved_cursor`), and `?1049h` saves it
/// there and switches — so the program's own `?1049l` brings back that
/// screen and that cursor. Then the frame, the modes and the frame's cursor.
pub(super) fn build_alternate_seed(modes: &PaneModes, normal: &[u8], frame: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        RESET.len() + normal.len() + line_feeds(normal) + frame.len() + line_feeds(frame) + 192,
    );
    out.extend_from_slice(RESET);
    write_rows(&mut out, normal);
    out.extend_from_slice(b"\x1b[0m");
    if let Some((x, y)) = modes.alternate_saved_cursor {
        let _ = write!(
            ByteWriter(&mut out),
            "\x1b[{};{}H",
            y.saturating_add(1),
            x.saturating_add(1)
        );
    }
    out.extend_from_slice(b"\x1b[?1049h\x1b[H");
    // The alternate screen has no scrollback: trailing blank rows add
    // nothing (the switch cleared it) and could only scroll the frame off
    // the top of a terminal shorter than the pane.
    let mut frame = frame.strip_suffix(b"\n").unwrap_or(frame);
    while let Some(rest) = frame.strip_suffix(b"\n") {
        frame = rest;
    }
    write_rows(&mut out, frame);
    restore_modes(&mut out, modes);
    out.extend_from_slice(END);
    out
}

/// `seed` (a [`build_seed`] or [`build_alternate_seed`]) with an earlier
/// session's history above it: a shell respawned after a reboot under a new
/// session id continues the old one, whose stored snapshot it shows first.
/// Only for a seed that reaches back to the session's first history row
/// ([`continues_above`]); otherwise rows of its own would be missing between
/// the two.
///
/// Right after the seed's reset: `earlier` (see [`earlier_history`]), then
/// `height` line feeds, which scroll every row of it into history (a short
/// one moves down first, so exactly its rows scroll and no blank rows
/// follow them), then home. The seed's own rows follow on an empty screen,
/// as in a fresh terminal. A `seed` that does not start with the reset is
/// returned as it is.
pub(super) fn with_earlier(seed: Vec<u8>, earlier: &[u8], height: u32) -> Vec<u8> {
    let Some(rest) = seed.strip_prefix(RESET) else {
        return seed;
    };
    let height = usize::try_from(height).unwrap_or(0);
    let mut out = Vec::with_capacity(seed.len() + earlier.len() + height * 2 + 16);
    out.extend_from_slice(RESET);
    out.extend_from_slice(earlier);
    out.extend_from_slice(b"\x1b[0m");
    for _ in 0..height {
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\x1b[H");
    out.extend_from_slice(rest);
    out
}

/// A stored snapshot as the history a continuing session shows above its
/// own: only its text and colours ([`text_and_sgr`]), its trailing blank rows
/// and resets dropped, at most the newest `max_rows` rows kept (so
/// continuing over and over cannot grow it without bound), ending in an SGR
/// reset. `None` when nothing is left.
pub(super) fn earlier_history(snapshot: &[u8], max_rows: usize) -> Option<Vec<u8>> {
    let text = text_and_sgr(snapshot);
    let mut rows = text.as_slice();
    while let Some(rest) = [&b"\x1b[0m"[..], b"\x1b[m", b"\r\n", b"\n", b" "]
        .iter()
        .find_map(|tail| rows.strip_suffix(*tail))
    {
        rows = rest;
    }
    if rows.is_empty() {
        return None;
    }
    let mut breaks = 0;
    let mut start = 0;
    for at in (0..rows.len()).rev() {
        if rows[at] == b'\n' {
            breaks += 1;
            if breaks == max_rows {
                start = at + 1;
                break;
            }
        }
    }
    let mut out = rows[start..].to_vec();
    out.extend_from_slice(b"\x1b[0m");
    Some(out)
}

/// LF-terminated capture rows, CRLF-joined with no break after the last one:
/// written from the top of an empty screen of the pane's size, the last row
/// lands on the screen's last row and everything above scrolls into history.
fn write_rows(out: &mut Vec<u8>, content: &[u8]) {
    let rows = content.strip_suffix(b"\n").unwrap_or(content);
    let mut rest = rows;
    while let Some(i) = rest.iter().position(|&b| b == b'\n') {
        out.extend_from_slice(&rest[..i]);
        out.extend_from_slice(b"\r\n");
        rest = &rest[i + 1..];
    }
    out.extend_from_slice(rest);
}

fn line_feeds(bytes: &[u8]) -> usize {
    // As `rewrite_lf_to_crlf` in raum-tmux: clippy's fix is the `bytecount`
    // crate, a dependency for a pass cheaper than the copy that follows it.
    #[allow(clippy::naive_bytecount)]
    let count = bytes.iter().filter(|&&b| b == b'\n').count();
    count
}

/// The text and colours of a stored snapshot, nothing else: printable text,
/// line breaks, tabs and SGR (`CSI … m`); a cursor-forward (`CSI n C`, which
/// a terminal serializer writes for runs of blank cells) becomes that many
/// spaces. Every other control is dropped — modes (mouse and focus
/// reporting, keypad, bracketed paste, the alternate screen), cursor
/// addressing, erases, OSC/DCS strings, single-byte escapes.
///
/// A stored snapshot can end with the modes of whatever ran in it, say an
/// nvim with mouse and focus reporting (every snapshot an earlier raum
/// wrote from its web terminal does). Replayed as the earlier
/// history of a new shell, those modes would stay on, and its prompt would
/// get the mouse and focus reports as typed garbage (and the new session's
/// own snapshots would carry them on).
pub(super) fn text_and_sgr(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b != 0x1b {
            if (b >= 0x20 && b != 0x7f) || matches!(b, b'\r' | b'\n' | b'\t') {
                out.push(b);
            }
            i += 1;
            continue;
        }
        let Some(&kind) = bytes.get(i + 1) else {
            break;
        };
        match kind {
            b'[' => {
                // CSI: parameters and intermediates (0x20–0x3f), then a final
                // byte (0x40–0x7e).
                let start = i + 2;
                let mut end = start;
                while end < bytes.len() && (0x20..=0x3f).contains(&bytes[end]) {
                    end += 1;
                }
                let Some(&last) = bytes.get(end) else {
                    break;
                };
                let params = &bytes[start..end];
                match last {
                    b'm' if params
                        .iter()
                        .all(|&p| p.is_ascii_digit() || p == b';' || p == b':') =>
                    {
                        out.extend_from_slice(&bytes[i..=end]);
                    }
                    b'C' if params.iter().all(u8::is_ascii_digit) => {
                        let count = std::str::from_utf8(params)
                            .ok()
                            .and_then(|n| n.parse::<usize>().ok())
                            .unwrap_or(1)
                            .clamp(1, 4096);
                        out.resize(out.len() + count, b' ');
                    }
                    _ => {}
                }
                i = end + 1;
            }
            // OSC, DCS, SOS, PM, APC: a string up to ST (`ESC \`) or BEL.
            b']' | b'P' | b'X' | b'^' | b'_' => {
                let mut end = i + 2;
                loop {
                    match bytes.get(end) {
                        None => {
                            end = bytes.len();
                            break;
                        }
                        Some(0x07) => {
                            end += 1;
                            break;
                        }
                        Some(0x1b) if bytes.get(end + 1) == Some(&b'\\') => {
                            end += 2;
                            break;
                        }
                        Some(_) => end += 1,
                    }
                }
                i = end;
            }
            // `ESC` + intermediates + a final byte (charsets, `ESC 7`, `ESC =`,
            // `ESC c`, …).
            _ => {
                let mut end = i + 1;
                while end < bytes.len() && (0x20..=0x2f).contains(&bytes[end]) {
                    end += 1;
                }
                i = end + 1;
            }
        }
    }
    out
}

/// Rows `text` takes in a terminal `cols` wide: each line at least one,
/// more when it is wider. Escape sequences take no columns; characters take
/// [`columns`]. A wide character that does not fit at the end of a row
/// moves to the next one, as a terminal wraps it. Used to tell the library
/// how many rows a seed carries and to take the continued history's rows
/// off what the terminal reports holding (tmux's own rows are counted by
/// tmux, exactly).
pub(super) fn rows_at_width(text: &[u8], cols: u16) -> u32 {
    if text.is_empty() {
        return 0;
    }
    let cols = usize::from(cols.max(1));
    let mut rows: usize = 0;
    for line in text.split(|&b| b == b'\n') {
        let line = String::from_utf8_lossy(line);
        let mut chars = line.chars().peekable();
        let (mut line_rows, mut column) = (1, 0);
        while let Some(c) = chars.next() {
            if c == '\u{1b}' {
                skip_escape(&mut chars);
                continue;
            }
            let width = columns(c);
            if width == 0 {
                continue;
            }
            if column + width > cols {
                line_rows += 1;
                column = 0;
            }
            column += width;
        }
        rows += line_rows;
    }
    u32::try_from(rows).unwrap_or(u32::MAX)
}

/// Skip the rest of an escape sequence whose `ESC` was just read: a CSI up
/// to its final byte; an OSC, DCS, SOS, PM or APC string up to BEL or ESC
/// (a stored snapshot can hold titles and hyperlinks, which take no
/// columns); any other `ESC` with its intermediates and final byte.
fn skip_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.next() {
        Some('[') => {
            while chars
                .next_if(|c| !('\u{40}'..='\u{7e}').contains(c))
                .is_some()
            {}
            chars.next();
        }
        Some(']' | 'P' | 'X' | '^' | '_') => {
            // ESC ends the string as a terminal ends it (`ESC \` is ST).
            while let Some(c) = chars.next() {
                if c == '\u{1b}' {
                    chars.next_if_eq(&'\\');
                    break;
                }
                if c == '\u{7}' {
                    break;
                }
            }
        }
        Some(c) if ('\u{20}'..='\u{2f}').contains(&c) => {
            while chars
                .next_if(|c| ('\u{20}'..='\u{2f}').contains(c))
                .is_some()
            {}
            chars.next();
        }
        _ => {}
    }
}

/// Columns a character takes in a terminal: 0 for controls, combining marks,
/// zero-width and variation selectors; 2 for East Asian wide and fullwidth
/// characters and emoji; 1 otherwise. The ranges cover what terminals draw
/// wide in practice (CJK, Hangul, kana, fullwidth forms, the emoji blocks).
fn columns(c: char) -> usize {
    let code = u32::from(c);
    match code {
        0..=0x1f | 0x7f..=0x9f => 0,
        0x0300..=0x036f
        | 0x0483..=0x0489
        | 0x0591..=0x05bd
        | 0x0610..=0x061a
        | 0x064b..=0x065f
        | 0x200b..=0x200f
        | 0x20d0..=0x20ff
        | 0xfe00..=0xfe0f
        | 0xfe20..=0xfe2f
        | 0xe0100..=0xe01ef => 0,
        0x1100..=0x115f
        | 0x231a..=0x231b
        | 0x2329..=0x232a
        | 0x23e9..=0x23ec
        | 0x23f0
        | 0x23f3
        | 0x25fd..=0x25fe
        | 0x2614..=0x2615
        | 0x2648..=0x2653
        | 0x267f
        | 0x2693
        | 0x26a1
        | 0x26aa..=0x26ab
        | 0x26bd..=0x26be
        | 0x26c4..=0x26c5
        | 0x26ce
        | 0x26d4
        | 0x26ea
        | 0x26f2..=0x26f3
        | 0x26f5
        | 0x26fa
        | 0x26fd
        | 0x2705
        | 0x270a..=0x270b
        | 0x2728
        | 0x274c
        | 0x274e
        | 0x2753..=0x2755
        | 0x2757
        | 0x2795..=0x2797
        | 0x27b0
        | 0x27bf
        | 0x2b1b..=0x2b1c
        | 0x2b50
        | 0x2b55
        | 0x2e80..=0x303e
        | 0x3041..=0x33ff
        | 0x3400..=0x4dbf
        | 0x4e00..=0x9fff
        | 0xa000..=0xa4cf
        | 0xa960..=0xa97f
        | 0xac00..=0xd7a3
        | 0xf900..=0xfaff
        | 0xfe10..=0xfe19
        | 0xfe30..=0xfe6f
        | 0xff00..=0xff60
        | 0xffe0..=0xffe6
        | 0x16fe0..=0x16fe4
        | 0x17000..=0x18cff
        | 0x1b000..=0x1b2ff
        | 0x1f004
        | 0x1f0cf
        | 0x1f18e
        | 0x1f191..=0x1f19a
        | 0x1f200..=0x1f251
        | 0x1f300..=0x1f64f
        | 0x1f680..=0x1f6ff
        | 0x1f7e0..=0x1f7eb
        | 0x1f90c..=0x1f9ff
        | 0x1fa70..=0x1faff
        | 0x20000..=0x3fffd => 2,
        _ => 1,
    }
}

/// Whether a seed carrying `window` rows of a `history`-row tmux history
/// holds all of it, so a continued session's history can sit directly above
/// it ([`with_earlier`]). A shallower seed would leave the session's own
/// older rows missing between the two; the earlier history then waits until
/// history on demand reaches back that far ([`History::deepen`]).
pub(super) fn continues_above(window: u32, history: u32) -> bool {
    window >= history
}

/// `write!` into a byte buffer (the sequences written are ASCII).
struct ByteWriter<'a>(&'a mut Vec<u8>);

impl std::fmt::Write for ByteWriter<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}

/// A stored snapshot shown on its own, in place of whatever the terminal
/// held (its session has no live pane to seed from).
pub(super) fn build_replay(snapshot: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(RESET.len() + snapshot.len() + 4);
    out.extend_from_slice(RESET);
    out.extend_from_slice(snapshot);
    out.extend_from_slice(b"\x1b[0m");
    out.extend_from_slice(END);
    out
}

/// SGR reset, the pane's modes, its scroll region, then the cursor. RESET put
/// every mode at its power-on value, so only the ones that differ are sent
/// (the control transport's attach paint does the same, plus bracketed paste
/// and the scroll region here).
fn restore_modes(out: &mut Vec<u8>, modes: &PaneModes) {
    out.extend_from_slice(b"\x1b[0m");
    let set = |out: &mut Vec<u8>, on: bool, seq: &[u8]| {
        if on {
            out.extend_from_slice(seq);
        }
    };
    set(out, !modes.cursor_visible, b"\x1b[?25l");
    set(out, modes.keypad_cursor, b"\x1b[?1h");
    set(out, modes.keypad_app, b"\x1b=");
    set(out, !modes.wrap, b"\x1b[?7l");
    set(out, modes.insert, b"\x1b[4h");
    set(out, modes.mouse_standard, b"\x1b[?1000h");
    set(out, modes.mouse_button, b"\x1b[?1002h");
    set(out, modes.mouse_any, b"\x1b[?1003h");
    set(out, modes.mouse_utf8, b"\x1b[?1005h");
    set(out, modes.mouse_sgr, b"\x1b[?1006h");
    set(out, modes.bracketed_paste, b"\x1b[?2004h");
    let mut text = String::new();
    // A scroll region narrower than the screen (DECSTBM homes the cursor, so
    // it goes before the cursor is placed).
    if modes.height > 0
        && modes.scroll_lower > modes.scroll_upper
        && (modes.scroll_upper > 0 || modes.scroll_lower + 1 < modes.height)
    {
        let _ = write!(
            text,
            "\x1b[{};{}r",
            modes.scroll_upper + 1,
            modes.scroll_lower + 1
        );
    }
    // Setting origin mode homes the cursor to the region's top and makes CUP
    // relative to it, so it goes before the cursor, which is then placed
    // relative to the region (tmux reports the cursor absolute).
    let row = if modes.origin {
        text.push_str("\x1b[?6h");
        modes.cursor_y.saturating_sub(modes.scroll_upper)
    } else {
        modes.cursor_y
    };
    let _ = write!(text, "\x1b[{};{}H", row + 1, modes.cursor_x + 1);
    out.extend_from_slice(text.as_bytes());
}

// ---------------------------------------------------------------------------
// The gate between a route's live output and its terminal
// ---------------------------------------------------------------------------

/// Bytes a hold keeps before giving up on exactness: past this the oldest
/// chunks go (they precede any capture still to come, which covers them; the
/// hold reports itself lossy so its owner repaints).
const MAX_HELD_BYTES: usize = 32 * 1024 * 1024;

/// Live output on its way into one native terminal: passed straight through,
/// or held while a seed is captured.
///
/// Chunks are numbered as they arrive; a seed takes a [`Gate::mark`] just
/// before its capture and later [`Gate::finish`]es with the seed bytes and
/// `keep_from = mark`. Everything that arrived before the mark is contained
/// in the capture and dropped; everything after is delivered behind the
/// seed, in order. While the owner holds the gate's lock, nothing else
/// reaches the terminal — the bridge's next chunk waits for it.
///
/// The seam after a seed. tmux's cut falls between its reads of the pane,
/// so the first output after it can start with the rest of a character or
/// escape sequence whose start tmux took in before the cut. The start of an
/// escape sequence is what tmux's parser holds (`capture-pane -P`): the seed
/// carries it, and [`Gate::seeded`] writes it right after the seed, so the
/// output completes it in the terminal as it did in tmux. tmux does not
/// report the start of a UTF-8 character, but its tail is recognisable —
/// continuation bytes (`0x80`–`0xBF`) are never the start of anything — and
/// dropped: the seed ends complete, so a terminal would only draw them as
/// U+FFFD. The seam before a seed needs nothing: every seed starts with RIS
/// (`ESC c`), which ends whatever sequence the last live chunk left open.
#[derive(Debug, Default)]
pub(super) struct Gate {
    held: Option<Held>,
    /// When the last chunk arrived, held or not.
    last_arrival: Option<Instant>,
    /// Leading UTF-8 continuation bytes the output after a seed may still
    /// drop (see above); 0 once a byte that is not one has passed.
    fragment: usize,
}

/// The most continuation bytes a character can have left after its first.
const MAX_FRAGMENT: usize = 3;

#[derive(Debug, Default)]
struct Held {
    chunks: VecDeque<(u64, Vec<u8>)>,
    next_seq: u64,
    bytes: usize,
    /// The newest chunk dropped to stay under [`MAX_HELD_BYTES`].
    dropped: Option<u64>,
}

impl Gate {
    /// Start holding (no-op while already holding).
    pub(super) fn hold(&mut self) {
        if self.held.is_none() {
            self.held = Some(Held::default());
        }
    }

    pub(super) fn is_holding(&self) -> bool {
        self.held.is_some()
    }

    /// One chunk of live output: to `sink` when passing, kept when holding.
    pub(super) fn deliver(&mut self, bytes: &[u8], sink: &mut dyn FnMut(&[u8])) {
        self.last_arrival = Some(Instant::now());
        let Some(held) = self.held.as_mut() else {
            self.pass(bytes, sink);
            return;
        };
        let seq = held.next_seq;
        held.next_seq += 1;
        held.bytes += bytes.len();
        held.chunks.push_back((seq, bytes.to_vec()));
        while held.bytes > MAX_HELD_BYTES {
            let Some((seq, dropped)) = held.chunks.pop_front() else {
                break;
            };
            held.bytes -= dropped.len();
            held.dropped = Some(seq);
        }
    }

    /// A seed was just written to the terminal. `pending`, the escape
    /// sequence tmux's parser was in the middle of at the cut, goes to `sink`
    /// next, for the output to complete. Without one, the output drops a
    /// leading UTF-8 fragment (see [`Gate`]); with one, its next bytes belong
    /// to the sequence and pass as they are.
    pub(super) fn seeded(&mut self, pending: &[u8], sink: &mut dyn FnMut(&[u8])) {
        if pending.is_empty() {
            self.fragment = MAX_FRAGMENT;
        } else {
            self.fragment = 0;
            sink(pending);
        }
    }

    /// `bytes` to `sink`, without the continuation bytes of a character cut
    /// by the last seed. A chunk of nothing but them leaves the rest of the
    /// budget to the next one.
    fn pass(&mut self, bytes: &[u8], sink: &mut dyn FnMut(&[u8])) {
        if self.fragment == 0 {
            sink(bytes);
            return;
        }
        let lead = bytes
            .iter()
            .take(self.fragment)
            .take_while(|&&b| (0x80..=0xbf).contains(&b))
            .count();
        self.fragment = if lead == bytes.len() {
            self.fragment - lead
        } else {
            0
        };
        if lead > 0 {
            tracing::debug!(lead, "native_term: dropped a character cut by the seed");
        }
        if lead < bytes.len() {
            sink(&bytes[lead..]);
        }
    }

    /// The number the next held chunk will get: the cut a capture taken now
    /// makes. 0 when not holding.
    pub(super) fn mark(&self) -> u64 {
        self.held.as_ref().map_or(0, |held| held.next_seq)
    }

    pub(super) fn last_arrival(&self) -> Option<Instant> {
        self.last_arrival
    }

    /// Stop holding: `prefix` (the seed) to `sink`, then the held chunks
    /// numbered `keep_from` or later, in order; from here on chunks pass.
    /// True when the hold had to drop chunks it was asked to keep.
    pub(super) fn finish(
        &mut self,
        prefix: Option<&[u8]>,
        keep_from: u64,
        sink: &mut dyn FnMut(&[u8]),
    ) -> bool {
        if let Some(prefix) = prefix.filter(|p| !p.is_empty()) {
            sink(prefix);
            self.seeded(&[], sink);
        }
        let Some(held) = self.held.take() else {
            return false;
        };
        let lost_kept = held.dropped.is_some_and(|seq| seq >= keep_from);
        for (seq, chunk) in held.chunks {
            if seq >= keep_from {
                self.pass(&chunk, sink);
            }
        }
        lost_kept
    }

    /// Stop holding and deliver everything held (nothing was captured).
    pub(super) fn release(&mut self, sink: &mut dyn FnMut(&[u8])) -> bool {
        self.finish(None, 0, sink)
    }

    /// Stop holding and drop everything held (the terminal is gone).
    pub(super) fn discard(&mut self) {
        self.held = None;
        self.fragment = 0;
    }
}

// ---------------------------------------------------------------------------
// Seed jobs
// ---------------------------------------------------------------------------

/// Work queued for one session's native terminal. At most one runs per
/// session; requests that arrive meanwhile collapse into one pending job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Job {
    /// Seed the terminal from tmux (or, with no tmux session, from its
    /// stored snapshot). `bridge_since`: a bridge for the session was being
    /// built at that instant — wait for its first frame before capturing, so
    /// the capture is taken after the bridge's own attach paint (which the
    /// seed then replaces). `deeper`: a history request merged into it — the
    /// seed goes deeper first if tmux has older rows; it runs either way.
    Seed {
        bridge_since: Option<Instant>,
        deeper: Option<Deeper>,
    },
    /// The user scrolled to the top of the terminal (`history-request`):
    /// seed it deeper if tmux has rows older than it holds, else nothing.
    Deepen(Deeper),
    /// The session died and is waiting for Recover: show its stored snapshot.
    Replay,
}

impl Job {
    /// A seed with no history request in it.
    pub(super) fn seed(bridge_since: Option<Instant>) -> Self {
        Self::Seed {
            bridge_since,
            deeper: None,
        }
    }

    /// Carries a history request: running it may seed the terminal deeper.
    pub(super) fn goes_deeper(self) -> bool {
        matches!(
            self,
            Self::Deepen(_)
                | Self::Seed {
                    deeper: Some(_),
                    ..
                }
        )
    }
}

/// Whether a history request is queued: not when a job carrying one is
/// running for the same terminal. That request was made against the rows the
/// running seed is about to replace with a deeper window, so it is already
/// being answered; queuing it would add another step for one scroll. (The
/// library also holds its next request back until a seed lands; this makes a
/// request idempotent on the backend's side too.) Requests made while one only
/// waits collapse in [`merge_jobs`]; anything else is queued.
pub(super) fn takes_request(next: Job, running_deeper: bool) -> bool {
    !(running_deeper && matches!(next, Job::Deepen(_)))
}

/// A `history-request`: `rows` is how many scrollback rows the terminal
/// holds above its screen, `max_rows` the most history rows a seed into it
/// can carry at its width (contract 8), each when it said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Deeper {
    pub(super) rows: Option<u32>,
    pub(super) max_rows: Option<u32>,
}

/// The job to run next when `next` is requested while `pending` waits. The
/// newest request wins — it describes the session's latest state — except
/// that seeds merge, keeping the newest bridge to wait for, and a history
/// request is never lost to a seed: it rides along in it. A history request
/// for a session waiting for Recover is dropped (it has no tmux history).
pub(super) fn merge_jobs(pending: Option<Job>, next: Job) -> Job {
    match (pending, next) {
        (
            Some(Job::Seed {
                bridge_since: a,
                deeper: da,
            }),
            Job::Seed {
                bridge_since: b,
                deeper: db,
            },
        ) => Job::Seed {
            bridge_since: a.max(b),
            deeper: db.or(da),
        },
        (Some(Job::Seed { bridge_since, .. }), Job::Deepen(deeper)) => Job::Seed {
            bridge_since,
            deeper: Some(deeper),
        },
        (
            Some(Job::Deepen(deeper)),
            Job::Seed {
                bridge_since,
                deeper: newer,
            },
        ) => Job::Seed {
            bridge_since,
            deeper: newer.or(Some(deeper)),
        },
        (Some(Job::Replay), Job::Deepen(_)) => Job::Replay,
        (_, next) => next,
    }
}

// ---------------------------------------------------------------------------
// History on demand (contract 8)
// ---------------------------------------------------------------------------

/// How much of its session's tmux history one native terminal holds, and how
/// much its next seed takes. One per terminal: a recreated terminal (parked
/// and shown again, a restart, a new session id after a reboot) starts over
/// at [`SEED_HISTORY_LINES`].
///
/// Rows are tmux's history rows (`#{history_size}`, `capture-pane -S`) at
/// the pane's width, which is the terminal's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct History {
    /// History rows the next seed takes at least.
    depth: u32,
    /// The last seed that landed in this terminal; `None` while it has had
    /// none (it is new, or shows a stored snapshot instead).
    landed: Option<Landed>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Landed {
    /// tmux's history size at the seed's cut.
    history: u32,
    /// Rows of it the seed carried.
    captured: u32,
    /// Rows of a continued session's history shown above them (0: none).
    earlier: u32,
}

impl Default for History {
    fn default() -> Self {
        Self {
            depth: SEED_HISTORY_LINES,
            landed: None,
        }
    }
}

impl History {
    #[cfg(test)]
    pub(super) fn depth(self) -> u32 {
        self.depth
    }

    /// History rows a seed taken now carries: the depth (tmux's capture
    /// stops at its oldest row). Not what the terminal may hold beyond it:
    /// live output past the library's limit evicts its oldest rows, so that
    /// is never assumed (contract 8).
    pub(super) fn window(self) -> u32 {
        self.depth
    }

    /// A history request, with tmux holding `history_now` rows.
    ///
    /// Decided from what the terminal reports holding (`rows`, minus the
    /// continued history shown above; without it, what the last seed
    /// carried) and from tmux: the depth becomes [`HISTORY_STEP`] rows past
    /// what the terminal holds, and never less than it was, capped at what
    /// tmux has and at what fits at the terminal's width (`max_rows`). A
    /// terminal that lost rows to its limit therefore gets them back (at
    /// the same depth once the cap is reached, from a fresh capture).
    /// Returns the depth to seed at, or `None` — depth unchanged — when no
    /// seed has landed yet (the first one is still coming) or when the
    /// terminal holds all that can be reached. A request for the rows the
    /// last seed already carried (the terminal lost some to its limit, tmux
    /// unchanged) is served: the library sizes the terminal for the rows a
    /// seed announces, and its cooldown paces repeats. A continued
    /// session's history the terminal does not show yet waits above the
    /// oldest row: while all
    /// of tmux's history fits, the request goes to all of it, and the next
    /// seed brings it ([`continues_above`]).
    pub(super) fn deepen(
        &mut self,
        history_now: u32,
        deeper: Deeper,
        continued: bool,
    ) -> Option<u32> {
        let landed = self.landed?;
        let own = deeper
            .rows
            .map_or(landed.captured, |rows| rows.saturating_sub(landed.earlier));
        let reach = deeper
            .max_rows
            .map_or(history_now, |most| most.min(history_now));
        let earlier_waiting = continued && landed.earlier == 0 && reach >= history_now;
        if own >= reach && !earlier_waiting {
            return None;
        }
        let depth = own.saturating_add(HISTORY_STEP).max(self.depth).min(reach);
        self.depth = depth;
        Some(depth)
    }

    /// `history-release` (contract 8): the user has stayed at the bottom of
    /// a deep terminal, which goes back to [`SEED_HISTORY_LINES`]. True
    /// when that changes what a seed carries (the caller re-seeds, and the
    /// library returns the terminal to its small surface).
    pub(super) fn release(&mut self) -> bool {
        let deep = self.depth > SEED_HISTORY_LINES
            || self
                .landed
                .is_some_and(|l| l.captured.saturating_add(l.earlier) > SEED_HISTORY_LINES);
        self.depth = SEED_HISTORY_LINES;
        deep
    }

    /// A seed carrying `window` rows landed, cut when tmux held `history`
    /// rows, with `earlier` rows of a continued session's history above.
    pub(super) fn landed(&mut self, window: u32, history: u32, earlier: u32) {
        self.landed = Some(Landed {
            history,
            captured: window.min(history),
            earlier,
        });
    }

    /// No seed has landed in this terminal: it is new (or shows a stored
    /// snapshot), and its first reported size may not be its last.
    pub(super) fn is_fresh(self) -> bool {
        self.landed.is_none()
    }

    /// The terminal was replaced with something else (a stored snapshot):
    /// none of the session's tmux rows are in it.
    pub(super) fn cleared(&mut self) {
        self.landed = None;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn modes() -> PaneModes {
        PaneModes {
            width: 20,
            height: 3,
            cursor_x: 4,
            cursor_y: 2,
            ..PaneModes::default()
        }
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }

    #[test]
    fn seed_resets_then_writes_rows_crlf_joined_then_places_the_cursor() {
        let seed = build_seed(&modes(), b"h1\nh2\nrow1\nrow2\n> x\n");
        assert_eq!(
            text(&seed),
            "\x1bc\x1b[?2026h\x1b[3J\x1b[H\x1b[2J\
             h1\r\nh2\r\nrow1\r\nrow2\r\n> x\
             \x1b[0m\x1b[3;5H\x1b[?2026l"
        );
    }

    /// No line break after the last row: one more would scroll the screen by
    /// a line and put the cursor one row off.
    #[test]
    fn seed_has_no_break_after_the_last_row_even_when_it_is_blank() {
        let seed = text(&build_seed(&modes(), b"a\n\n\n"));
        assert!(seed.contains("a\r\n\r\n\x1b[0m"), "{seed:?}");
        assert!(!seed.contains("\r\n\r\n\r\n"), "{seed:?}");
    }

    #[test]
    fn seed_restores_only_modes_that_differ_from_power_on() {
        let plain = text(&build_seed(&modes(), b"x\n"));
        assert!(plain.ends_with("x\x1b[0m\x1b[3;5H\x1b[?2026l"), "{plain:?}");

        let busy = PaneModes {
            cursor_visible: false,
            wrap: false,
            bracketed_paste: true,
            mouse_any: true,
            mouse_sgr: true,
            origin: true,
            scroll_upper: 1,
            scroll_lower: 2,
            ..modes()
        };
        let seed = text(&build_seed(&busy, b"x\n"));
        for seq in [
            "\x1b[?25l",
            "\x1b[?7l",
            "\x1b[?2004h",
            "\x1b[?1003h",
            "\x1b[?1006h",
        ] {
            assert!(seed.contains(seq), "missing {seq:?} in {seed:?}");
        }
        // Region narrower than the screen, origin mode, then the cursor
        // relative to the region (row 2 of the screen is row 1 of it).
        assert!(
            seed.ends_with("\x1b[2;3r\x1b[?6h\x1b[2;5H\x1b[?2026l"),
            "{seed:?}"
        );
        // A full-screen region is the default and is not sent.
        let full = PaneModes {
            scroll_upper: 0,
            scroll_lower: 2,
            ..modes()
        };
        assert!(text(&build_seed(&full, b"x\n")).ends_with("x\x1b[0m\x1b[3;5H\x1b[?2026l"));
    }

    /// A pane inside a full-screen program: the normal buffer first, the
    /// cursor where the normal screen had it, the switch (which saves that
    /// cursor), then the frame without its trailing blank rows, the modes
    /// and the frame's cursor.
    #[test]
    fn an_alternate_seed_puts_the_normal_buffer_under_the_frame() {
        let alternate = PaneModes {
            alternate_on: true,
            cursor_x: 2,
            cursor_y: 0,
            alternate_saved_cursor: Some((5, 1)),
            ..modes()
        };
        assert_eq!(
            text(&build_alternate_seed(
                &alternate,
                b"h1\nrow1\n$ ls\n",
                b"VIM\n~\n\n\n"
            )),
            "\x1bc\x1b[?2026h\x1b[3J\x1b[H\x1b[2J\
             h1\r\nrow1\r\n$ ls\
             \x1b[0m\x1b[2;6H\x1b[?1049h\x1b[H\
             VIM\r\n~\
             \x1b[0m\x1b[1;3H\x1b[?2026l"
        );
        // `?47h` saved no cursor: none is placed before the switch.
        let unsaved = PaneModes {
            alternate_saved_cursor: None,
            ..alternate
        };
        assert!(
            text(&build_alternate_seed(&unsaved, b"x\n", b"F\n")).contains("x\x1b[0m\x1b[?1049h")
        );
        // An empty normal buffer and frame still switch screens.
        assert!(text(&build_alternate_seed(&unsaved, b"", b"")).contains("\x1b[?1049h\x1b[H"));
    }

    /// A continuing session's seed: the earlier history right after the
    /// reset, scrolled away by one line feed per screen row, then the seed.
    #[test]
    fn a_seed_can_carry_an_earlier_session_s_history() {
        let seed = build_seed(&modes(), b"$ \n\n\n");
        let continued = text(&with_earlier(seed.clone(), b"old 1\r\nold 2\x1b[0m", 3));
        assert_eq!(
            continued,
            format!(
                "\x1bc\x1b[?2026h\x1b[3J\x1b[H\x1b[2J\
                 old 1\r\nold 2\x1b[0m\x1b[0m\r\n\r\n\r\n\x1b[H{}",
                text(&seed[RESET.len()..])
            )
        );
        // Not a seed: left alone.
        assert_eq!(with_earlier(b"raw".to_vec(), b"x", 3), b"raw".to_vec());
    }

    #[test]
    fn earlier_history_trims_the_snapshot_and_keeps_the_newest_rows() {
        let snapshot = b"r1\r\nr2\r\nr3\r\n\r\n\r\n\x1b[0m";
        assert_eq!(
            earlier_history(snapshot, 10).as_deref(),
            Some(&b"r1\r\nr2\r\nr3\x1b[0m"[..])
        );
        assert_eq!(
            earlier_history(snapshot, 2).as_deref(),
            Some(&b"r2\r\nr3\x1b[0m"[..])
        );
        assert_eq!(
            earlier_history(snapshot, 1).as_deref(),
            Some(&b"r3\x1b[0m"[..])
        );
        assert_eq!(earlier_history(b"\r\n\r\n\x1b[0m", 10), None);
        assert_eq!(earlier_history(b"", 10), None);
    }

    #[test]
    fn replay_resets_then_shows_the_snapshot() {
        assert_eq!(
            text(&build_replay(b"old\r\nscreen")),
            "\x1bc\x1b[?2026h\x1b[3J\x1b[H\x1b[2Jold\r\nscreen\x1b[0m\x1b[?2026l"
        );
    }

    fn collect(gate: &mut Gate, bytes: &[u8], out: &mut Vec<Vec<u8>>) {
        gate.deliver(bytes, &mut |b| out.push(b.to_vec()));
    }

    #[test]
    fn a_passing_gate_delivers_immediately() {
        let mut gate = Gate::default();
        let mut out = Vec::new();
        collect(&mut gate, b"a", &mut out);
        collect(&mut gate, b"b", &mut out);
        assert_eq!(out, vec![b"a".to_vec(), b"b".to_vec()]);
        assert!(gate.last_arrival().is_some());
    }

    /// The ordering guarantee: what arrived before the capture's cut is in
    /// the capture and dropped; the seed comes first; what arrived after the
    /// cut follows in order; then output passes again.
    #[test]
    fn a_held_gate_puts_the_seed_between_covered_and_later_output() {
        let mut gate = Gate::default();
        let mut out = Vec::new();
        gate.hold();
        collect(&mut gate, b"attach-paint", &mut out);
        collect(&mut gate, b"before-cut", &mut out);
        assert!(out.is_empty(), "nothing passes while holding");
        let mark = gate.mark();
        collect(&mut gate, b"after-cut-1", &mut out);
        collect(&mut gate, b"after-cut-2", &mut out);
        let lossy = gate.finish(Some(b"SEED"), mark, &mut |b| out.push(b.to_vec()));
        assert!(!lossy);
        collect(&mut gate, b"live", &mut out);
        assert_eq!(
            out,
            vec![
                b"SEED".to_vec(),
                b"after-cut-1".to_vec(),
                b"after-cut-2".to_vec(),
                b"live".to_vec()
            ]
        );
        assert!(!gate.is_holding());
    }

    #[test]
    fn releasing_a_hold_delivers_everything_in_order() {
        let mut gate = Gate::default();
        let mut out = Vec::new();
        gate.hold();
        collect(&mut gate, b"1", &mut out);
        gate.hold(); // a second hold keeps the first's chunks
        collect(&mut gate, b"2", &mut out);
        assert!(!gate.release(&mut |b| out.push(b.to_vec())));
        assert_eq!(out, vec![b"1".to_vec(), b"2".to_vec()]);
        let mut gate = Gate::default();
        gate.hold();
        collect(&mut gate, b"gone", &mut out);
        gate.discard();
        assert!(!gate.is_holding());
    }

    #[test]
    fn an_overfull_hold_drops_the_oldest_and_says_so_only_if_it_mattered() {
        let mut gate = Gate::default();
        let mut out = Vec::new();
        gate.hold();
        let big = vec![b'x'; MAX_HELD_BYTES / 2 + 1];
        collect(&mut gate, &big, &mut out); // seq 0, dropped below
        let mark = gate.mark(); // 1
        collect(&mut gate, &big, &mut out); // seq 1
        collect(&mut gate, b"tail", &mut out); // seq 2 — overflows, drops seq 0
        // Only chunks before the cut were dropped: the seed covers them.
        assert!(!gate.finish(Some(b"S"), mark, &mut |b| out.push(b.to_vec())));
        assert_eq!(out.len(), 3);

        let mut gate = Gate::default();
        gate.hold();
        collect(&mut gate, &big, &mut out);
        collect(&mut gate, &big, &mut out);
        collect(&mut gate, b"tail", &mut out);
        // Asked to keep everything, but seq 0 is gone.
        assert!(gate.finish(None, 0, &mut |_| {}));

        // One chunk over the cap, before the cut: dropped, and nothing that
        // was to be kept went with it.
        let mut gate = Gate::default();
        gate.hold();
        collect(&mut gate, &vec![b'x'; MAX_HELD_BYTES + 1], &mut out);
        let mark = gate.mark();
        assert!(!gate.finish(Some(b"S"), mark, &mut |_| {}));
    }

    /// The output after a seed drops the rest of a character the cut split
    /// (at most three continuation bytes, across chunks), and nothing else.
    #[test]
    fn the_output_after_a_seed_drops_a_character_the_cut_split() {
        // "é" is C3 A9: the cut took C3, the first chunk after it has A9.
        let mut gate = Gate::default();
        let mut out = Vec::new();
        gate.hold();
        let mark = gate.mark();
        collect(&mut gate, b"\xa9ok", &mut out);
        assert!(!gate.finish(Some(b"SEED"), mark, &mut |b| out.push(b.to_vec())));
        collect(&mut gate, b"\xa9 kept", &mut out);
        assert_eq!(
            out,
            vec![b"SEED".to_vec(), b"ok".to_vec(), b"\xa9 kept".to_vec()]
        );

        // The rest of a 4-byte character (three bytes) split over two
        // chunks; a fourth continuation byte is past the budget and stays.
        let mut gate = Gate::default();
        let mut out = Vec::new();
        gate.hold();
        gate.finish(Some(b"S"), 0, &mut |b| out.push(b.to_vec()));
        collect(&mut gate, b"\x9f", &mut out);
        collect(&mut gate, b"\x98\x80\x80x", &mut out);
        assert_eq!(out, vec![b"S".to_vec(), b"\x80x".to_vec()]);

        // A whole character first: nothing is dropped.
        let mut gate = Gate::default();
        let mut out = Vec::new();
        gate.seeded(&[], &mut |b| out.push(b.to_vec()));
        collect(&mut gate, "\u{e9}".as_bytes(), &mut out);
        assert_eq!(out, vec!["\u{e9}".as_bytes().to_vec()]);

        // A release (no seed) passes everything as it is.
        let mut gate = Gate::default();
        let mut out = Vec::new();
        gate.hold();
        collect(&mut gate, b"\xa9", &mut out);
        assert!(!gate.release(&mut |b| out.push(b.to_vec())));
        assert_eq!(out, vec![b"\xa9".to_vec()]);
    }

    /// With an escape sequence tmux was in the middle of at the cut, the
    /// sequence goes out first and the output after it passes untouched —
    /// its first bytes belong to the sequence (an OSC title may go on with
    /// UTF-8 the cut split). Without one, a leading fragment is dropped.
    #[test]
    fn a_pending_sequence_goes_first_and_disarms_the_fragment_drop() {
        let mut gate = Gate::default();
        let mut out = Vec::new();
        gate.hold();
        let mark = gate.mark();
        collect(&mut gate, b"\xa9tle\x07", &mut out);
        gate.seeded(b"\x1b]0;\xc3", &mut |b| out.push(b.to_vec()));
        assert!(!gate.finish(None, mark, &mut |b| out.push(b.to_vec())));
        collect(&mut gate, b"\xa9 kept", &mut out);
        assert_eq!(
            out,
            vec![
                b"\x1b]0;\xc3".to_vec(),
                b"\xa9tle\x07".to_vec(),
                b"\xa9 kept".to_vec()
            ]
        );

        let mut gate = Gate::default();
        let mut out = Vec::new();
        gate.hold();
        let mark = gate.mark();
        collect(&mut gate, b"\xa9ok", &mut out);
        gate.seeded(&[], &mut |b| out.push(b.to_vec()));
        assert!(!gate.finish(None, mark, &mut |b| out.push(b.to_vec())));
        assert_eq!(out, vec![b"ok".to_vec()]);
    }

    #[test]
    fn the_newest_job_wins_and_seeds_merge() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(5);
        let seed = Job::seed;
        assert_eq!(merge_jobs(None, Job::Replay), Job::Replay);
        assert_eq!(merge_jobs(Some(seed(None)), Job::Replay), Job::Replay);
        assert_eq!(merge_jobs(Some(Job::Replay), seed(None)), seed(None));
        assert_eq!(merge_jobs(Some(seed(Some(t1))), seed(None)), seed(Some(t1)));
        assert_eq!(
            merge_jobs(Some(seed(Some(t0))), seed(Some(t1))),
            seed(Some(t1))
        );
    }

    fn deeper(rows: Option<u32>) -> Deeper {
        Deeper {
            rows,
            max_rows: None,
        }
    }

    /// History requests collapse: any number of them while one waits is one
    /// pending job. Merged into a seed, the request rides along and the seed
    /// still waits for its bridge; a seed never loses one.
    #[test]
    fn history_requests_collapse_and_ride_along_with_seeds() {
        let t0 = Instant::now();
        let mut pending = None;
        for rows in [Some(100), None, Some(300)] {
            pending = Some(merge_jobs(pending, Job::Deepen(deeper(rows))));
        }
        assert_eq!(pending, Some(Job::Deepen(deeper(Some(300)))));

        let with_request = Job::Seed {
            bridge_since: Some(t0),
            deeper: Some(deeper(Some(7))),
        };
        assert_eq!(
            merge_jobs(Some(Job::seed(Some(t0))), Job::Deepen(deeper(Some(7)))),
            with_request
        );
        assert_eq!(
            merge_jobs(Some(Job::Deepen(deeper(Some(7)))), Job::seed(Some(t0))),
            with_request
        );
        // A later plain seed keeps the request; a newer request replaces it.
        assert_eq!(
            merge_jobs(Some(with_request), Job::seed(None)),
            with_request
        );
        assert_eq!(
            merge_jobs(Some(with_request), Job::Deepen(deeper(None))),
            Job::Seed {
                bridge_since: Some(t0),
                deeper: Some(deeper(None)),
            }
        );
        // A session waiting for Recover has no tmux history to go deeper in.
        assert_eq!(
            merge_jobs(Some(Job::Replay), Job::Deepen(deeper(None))),
            Job::Replay
        );
        assert_eq!(
            merge_jobs(Some(Job::Deepen(deeper(None))), Job::Replay),
            Job::Replay
        );
    }

    /// One scroll to the top asks once: a request made while a job carrying
    /// one runs is already being answered; every other job is queued.
    #[test]
    fn a_request_while_a_deeper_seed_runs_is_already_answered() {
        let request = Job::Deepen(deeper(None));
        let riding = Job::Seed {
            bridge_since: None,
            deeper: Some(deeper(Some(5))),
        };
        assert!(request.goes_deeper() && riding.goes_deeper());
        assert!(!Job::seed(None).goes_deeper() && !Job::Replay.goes_deeper());

        assert!(!takes_request(request, true));
        assert!(takes_request(request, false));
        for job in [Job::seed(None), riding, Job::Replay] {
            assert!(takes_request(job, true), "{job:?}");
        }
    }

    /// A terminal that has just had a seed of `captured` rows land, tmux
    /// holding `history`.
    fn seeded(captured: u32, history: u32) -> History {
        let mut h = History::default();
        h.landed(captured, history, 0);
        h
    }

    /// The terminal reports holding `rows`; it can take `max_rows`.
    fn request(rows: u32, max_rows: u32) -> Deeper {
        Deeper {
            rows: Some(rows),
            max_rows: Some(max_rows),
        }
    }

    #[test]
    fn each_request_goes_one_step_deeper_up_to_what_tmux_has() {
        let mut h = seeded(SEED_HISTORY_LINES, 35_000);
        assert_eq!(h.window(), 10_000);
        assert_eq!(
            h.deepen(35_000, request(10_000, 90_000), false),
            Some(20_000)
        );
        assert_eq!(h.window(), 20_000);
        h.landed(20_000, 35_000, 0);
        assert_eq!(
            h.deepen(35_000, request(20_000, 90_000), false),
            Some(30_000)
        );
        h.landed(30_000, 35_000, 0);
        // Capped at what tmux has.
        assert_eq!(
            h.deepen(35_000, request(30_000, 90_000), false),
            Some(35_000)
        );
        h.landed(35_000, 35_000, 0);
        // The terminal holds everything: nothing happens, the depth stays.
        assert_eq!(h.deepen(35_000, request(35_000, 90_000), false), None);
        assert_eq!(h.depth(), 35_000);
    }

    /// The depth never goes past what a seed into the terminal can carry at
    /// its width; a request beyond that is nothing.
    #[test]
    fn the_depth_is_capped_by_what_fits_at_the_terminal_s_width() {
        let mut h = seeded(SEED_HISTORY_LINES, 99_000);
        assert_eq!(
            h.deepen(99_000, request(10_000, 15_000), false),
            Some(15_000)
        );
        h.landed(15_000, 99_000, 0);
        assert_eq!(h.deepen(99_000, request(15_000, 15_000), false), None);
        // Wider still: what fits shrank below the depth; the next request
        // seeds what fits.
        assert_eq!(
            h.deepen(99_000, request(9_000, 12_000), false),
            Some(12_000)
        );
    }

    #[test]
    fn a_request_does_nothing_when_the_terminal_holds_all_tmux_has() {
        // tmux has fewer rows than the first seed took.
        let mut h = seeded(SEED_HISTORY_LINES, 4_000);
        assert_eq!(h.deepen(4_000, request(4_000, 90_000), false), None);
        assert_eq!(h.depth(), SEED_HISTORY_LINES);
        // Output since, and the terminal still holds all of it.
        assert_eq!(h.deepen(6_500, request(6_500, 90_000), false), None);
        // Without the terminal's count: what the last seed carried decides.
        assert_eq!(h.deepen(4_000, Deeper::default(), false), None);
    }

    /// Live output past the library's limit evicts the terminal's oldest rows
    /// while tmux keeps them: never assumed held, a request brings them back.
    #[test]
    fn rows_the_terminal_lost_to_its_limit_come_back() {
        // Seeded 10 000; 5 000 rows of output since; a wide terminal kept
        // only 8 700 of the 15 000.
        let mut h = seeded(SEED_HISTORY_LINES, 10_000);
        assert_eq!(
            h.deepen(15_000, request(8_700, 90_000), false),
            Some(15_000)
        );
        // The same at the cap: tmux holds 12 000 and so does the depth, the
        // terminal lost some; a fresh capture at the same depth restores them.
        let mut h = seeded(12_000, 12_000);
        h.depth = 12_000;
        assert_eq!(
            h.deepen(13_000, request(11_000, 90_000), false),
            Some(13_000)
        );
        let mut h = seeded(12_000, 12_000);
        h.depth = 12_000;
        assert_eq!(
            h.deepen(12_500, request(11_000, 12_000), false),
            Some(12_000)
        );
        // Without the terminal's count, output since the seed is not
        // assumed held: tmux has more than the seed carried, so it seeds.
        let mut h = seeded(SEED_HISTORY_LINES, 10_000);
        assert_eq!(h.deepen(15_000, Deeper::default(), false), Some(15_000));
        // The same rows as the last seed, tmux unchanged, but the terminal
        // lost some (a seed that landed before the library resized it): the
        // same rows again, so the library can give it room for them.
        let mut h = seeded(SEED_HISTORY_LINES, 10_000);
        assert_eq!(
            h.deepen(10_000, request(8_700, 90_000), false),
            Some(10_000)
        );
    }

    #[test]
    fn no_request_before_the_first_seed_has_landed() {
        let mut h = History::default();
        assert_eq!(h.deepen(90_000, request(12, 90_000), false), None);
        assert_eq!(h, History::default());
        h.landed(SEED_HISTORY_LINES, 90_000, 0);
        // Replaced by a stored snapshot: its tmux rows are gone from it.
        h.cleared();
        assert_eq!(h.deepen(90_000, request(10_000, 90_000), false), None);
        assert_eq!(h.depth(), SEED_HISTORY_LINES);
        // Seeded again: requests go deeper once more.
        h.landed(SEED_HISTORY_LINES, 90_000, 0);
        assert_eq!(
            h.deepen(90_000, request(10_000, 90_000), false),
            Some(20_000)
        );
    }

    /// Output since the seed counts by what the terminal reports: a step
    /// goes past what it holds, never back to a shallower window.
    #[test]
    fn a_step_goes_past_what_the_terminal_reports_holding() {
        let mut h = seeded(SEED_HISTORY_LINES, 40_000);
        // 15 000 rows of output since, all kept: the terminal holds 25 000.
        assert_eq!(
            h.deepen(55_000, request(25_000, 90_000), false),
            Some(35_000)
        );
        // At tmux's limit its count stops growing; the terminal's says it.
        let mut h = seeded(SEED_HISTORY_LINES, 100_000);
        assert_eq!(
            h.deepen(100_000, request(31_000, 90_000), false),
            Some(41_000)
        );
    }

    /// Back at the bottom for a while: the depth returns to the first one,
    /// and a re-seed is due only if the terminal was deep.
    #[test]
    fn a_release_returns_to_the_first_depth() {
        let mut h = seeded(SEED_HISTORY_LINES, 50_000);
        assert!(!h.release(), "never deep: nothing to shrink");
        assert_eq!(
            h.deepen(50_000, request(10_000, 90_000), false),
            Some(20_000)
        );
        h.landed(20_000, 50_000, 0);
        assert!(h.release());
        assert_eq!(h.window(), SEED_HISTORY_LINES);
        // Deep only because of a continued history above the rows.
        let mut h = History::default();
        h.landed(SEED_HISTORY_LINES, 4_000, 9_000);
        assert!(h.release());
    }

    /// A shell that continues an old session after a reboot: the old rows
    /// sit above the new session's only once the seed reaches back to its
    /// first row. The request that gets there brings them; after that the
    /// continued rows do not count as the session's own.
    #[test]
    fn a_continued_session_s_history_waits_above_the_oldest_row() {
        assert!(continues_above(SEED_HISTORY_LINES, 4_000));
        assert!(continues_above(4_000, 4_000));
        assert!(!continues_above(SEED_HISTORY_LINES, 25_000));

        // 25 000 rows of its own: the first seed does not reach back.
        let mut h = seeded(SEED_HISTORY_LINES, 25_000);
        assert_eq!(
            h.deepen(25_000, request(10_000, 90_000), true),
            Some(20_000)
        );
        h.landed(20_000, 25_000, 0);
        assert_eq!(
            h.deepen(25_000, request(20_000, 90_000), true),
            Some(25_000)
        );
        assert!(continues_above(h.window(), 25_000));
        h.landed(25_000, 25_000, 3_000);
        // Shown now; the terminal's 28 000 rows are 25 000 of its own.
        assert_eq!(h.deepen(25_000, request(28_000, 90_000), true), None);
        // The terminal holds all of tmux while the old rows are not shown
        // (a reflow): the request still brings them.
        let mut h = seeded(SEED_HISTORY_LINES, 12_000);
        assert_eq!(h.deepen(9_000, request(9_000, 90_000), true), Some(9_000));
        assert!(continues_above(h.window(), 9_000));
        // Without a continued history the same request is nothing.
        let mut h = seeded(SEED_HISTORY_LINES, 12_000);
        assert_eq!(h.deepen(9_000, request(9_000, 90_000), false), None);
        // When all of tmux does not fit, they cannot be reached: no loop.
        let mut h = seeded(15_000, 30_000);
        h.depth = 15_000;
        assert_eq!(h.deepen(30_000, request(15_000, 15_000), true), None);
    }

    #[test]
    fn rows_of_text_at_a_terminal_s_width() {
        assert_eq!(rows_at_width(b"", 80), 0);
        assert_eq!(rows_at_width(b"one\x1b[0m", 80), 1);
        assert_eq!(rows_at_width(b"one\r\ntwo\r\nthree\x1b[0m", 80), 3);
        // 25 columns of text (escapes take none) in a 10-column terminal.
        let wide = format!("\x1b[31m{}\x1b[0m\r\n\r\nx", "a".repeat(25));
        assert_eq!(rows_at_width(wide.as_bytes(), 10), 3 + 1 + 1);
        // A multi-byte character is one column; a combining mark none.
        assert_eq!(rows_at_width("\u{e9}\u{e9}e\u{301}".as_bytes(), 3), 1);
        // Wide characters take two; one that does not fit moves down.
        assert_eq!(rows_at_width("\u{7d42}\u{7aef}".as_bytes(), 4), 1);
        assert_eq!(rows_at_width("a\u{7d42}\u{7aef}".as_bytes(), 4), 2);
        assert_eq!(
            rows_at_width("\u{1f600}\u{1f600}\u{1f600}".as_bytes(), 5),
            2
        );
        assert_eq!(rows_at_width("\u{2502}\u{25cf}".as_bytes(), 2), 1);
        // Titles, hyperlinks and other strings take no columns; nor do
        // single escapes or charset designations.
        assert_eq!(
            rows_at_width(
                b"\x1b]0;a long window title\x07ab\x1b]8;;https://e.x\x1b\\cd",
                4
            ),
            1
        );
        assert_eq!(rows_at_width(b"\x1bPq#0;1;2\x1b\\\x1b(B\x1b7abcd", 4), 1);
    }

    /// What a snapshot an earlier raum's web terminal wrote looks like at
    /// its end: rows,
    /// then the modes of the program that ran (mouse, focus, keypad,
    /// bracketed paste, the alternate screen), a title, the cursor.
    const WEB_SNAPSHOT: &[u8] = b"$ nvim notes.txt\r\n\x1b[1;32mok\x1b[0m ab\x1b[3Ccd\r\n\
        \x1b[?1004h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h\x1b[?1h\x1b=\
        \x1b[?2004h\x1b[?1049h\x1b]0;nvim\x07\x1b]8;;https://x\x1b\\\x1b[4;2r\x1b(0\
        \x1b[12;5H\x1b[0m";

    #[test]
    fn earlier_history_keeps_only_text_and_colours() {
        let earlier = earlier_history(WEB_SNAPSHOT, 10_000).expect("rows");
        assert_eq!(
            text(&earlier),
            "$ nvim notes.txt\r\n\x1b[1;32mok\x1b[0m ab   cd\x1b[0m"
        );
        assert_eq!(
            text(&text_and_sgr(
                b"a\x07b\x08c\x7fd\x1bPq#0\x1b\\e\x1b7f\x1b[2Jg\x1b[?25lh\tz"
            )),
            "abcdefgh\tz"
        );
        // A string cut off at the end is dropped, not passed on.
        assert_eq!(text(&text_and_sgr(b"ok\x1b]0;unterminated")), "ok");
        assert_eq!(text(&text_and_sgr(b"ok\x1b[38;2;1;2")), "ok");
    }

    /// A window taken in two phases builds the same seed as the one capture
    /// of it, the older rows converted ahead of time.
    #[test]
    fn a_two_phase_seed_is_the_same_bytes_as_one() {
        let head = b"h1\nh2 wraps \x1b[0m".to_vec();
        let rest = b"into here\nrow1\n> x\n";
        let whole = [&head[..], &rest[..]].concat();
        assert_eq!(
            build_seed_after(&modes(), &crlf_rows(&head), rest),
            build_seed(&modes(), &whole)
        );
        let head = b"h1\nh2\n".to_vec();
        let whole = [&head[..], &rest[..]].concat();
        assert_eq!(
            build_seed_after(&modes(), &crlf_rows(&head), rest),
            build_seed(&modes(), &whole)
        );
    }

    #[test]
    fn seed_buffers_are_sized_to_their_rows() {
        let content = "row\n".repeat(1_000);
        let seed = build_seed(&modes(), content.as_bytes());
        assert!(
            seed.capacity() < content.len() + 1_000 + 256,
            "{}",
            seed.capacity()
        );
    }
}

/// Seeds checked by what they reproduce. A seed is fed into a second tmux
/// pane of the same size — tmux standing in for the native terminal as a
/// real VT emulator — and that pane must then show what the original shows:
/// the same history and screen row for row, the same cursor, the same
/// screen mode; and after the program in it leaves the alternate screen,
/// the same again.
///
/// Shell scenarios (`native/PLAN.md` wave 6): real scrollback, a coloured
/// prompt with the cursor in the middle of the command line, a wrapped
/// line, and a shell inside a full-screen program that then leaves it.
///
/// Each test runs its own tmux server on a unique socket (never `raum` or
/// `raum-dev`) and skips when `tmux` is not on `$PATH`.
#[cfg(test)]
mod replica_tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use raum_tmux::TmuxManager;

    use super::*;

    fn tmux_available() -> bool {
        Command::new("tmux")
            .arg("-V")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    static SEQ: AtomicU64 = AtomicU64::new(0);

    /// A tmux server of its own, killed however the test ends.
    struct Server {
        socket: String,
        mgr: TmuxManager,
    }

    impl Server {
        fn start() -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let socket = format!(
                "raum-replica-test-{}-{nanos}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            );
            Self {
                mgr: TmuxManager::with_socket(socket.clone()),
                socket,
            }
        }

        fn tmux(&self, args: &[&str]) -> String {
            let out = Command::new("tmux")
                .arg("-L")
                .arg(&self.socket)
                .args(args)
                .output()
                .expect("tmux");
            String::from_utf8_lossy(&out.stdout).into_owned()
        }

        /// A pane of `size` running `sh <script>`.
        fn run(&self, id: &str, script: &Path, size: (u32, u32)) {
            self.mgr
                .new_session(id, &PathBuf::from("/tmp"), Some("placeholder"), Some(size))
                .expect("new-session");
            self.mgr
                .respawn_with(id, &format!("sh '{}'", script.display()))
                .expect("respawn-pane");
        }

        /// What a person sees of a pane: every history and screen row as
        /// plain text (rows, not joined lines, so wrapping counts), every
        /// row with its colours, the cursor, and the screen mode.
        fn view(&self, id: &str) -> View {
            View {
                rows: self.tmux(&["capture-pane", "-p", "-S", "-", "-E", "-", "-t", id]),
                styled: self.tmux(&["capture-pane", "-p", "-e", "-S", "-", "-E", "-", "-t", id]),
                state: self
                    .tmux(&[
                        "display-message",
                        "-p",
                        "-t",
                        id,
                        "#{cursor_x},#{cursor_y} alt=#{alternate_on} hist=#{history_size}",
                    ])
                    .trim()
                    .to_string(),
            }
        }

        fn state(&self, id: &str) -> String {
            self.view(id).state
        }

        /// Seed `id` exactly as the native grid does, and the bytes it sends.
        fn seed(&self, id: &str) -> Vec<u8> {
            let target = self
                .mgr
                .seed_target(id)
                .expect("lookup")
                .expect("session exists");
            if target.alternate_on {
                let seed = self
                    .mgr
                    .capture_seed_alternate(
                        &target.pane_id,
                        SEED_HISTORY_LINES,
                        target.history_size,
                        &[],
                    )
                    .expect("capture");
                assert!(seed.modes.alternate_on);
                build_alternate_seed(
                    &seed.modes,
                    &seed.content,
                    seed.alternate.as_deref().expect("frame"),
                )
            } else {
                let seed = self
                    .mgr
                    .capture_seed(&target.pane_id, SEED_HISTORY_LINES, &[])
                    .expect("capture");
                assert!(seed.alternate.is_none() && !seed.modes.alternate_on);
                build_seed(&seed.modes, &seed.content)
            }
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.mgr.kill_server();
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    struct View {
        rows: String,
        styled: String,
        state: String,
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A replica pane's script (files named after `name`): shows `seed`,
    /// then — once `go` exists — `after`.
    fn replica_script(dir: &Path, name: &str, seed: &[u8], after: &[u8], go: &Path) -> PathBuf {
        let seed_path = dir.join(format!("{name}-seed.bin"));
        let after_path = dir.join(format!("{name}-after.bin"));
        std::fs::write(&seed_path, seed).expect("seed file");
        std::fs::write(&after_path, after).expect("after file");
        let script = dir.join(format!("{name}.sh"));
        std::fs::write(
            &script,
            format!(
                "cat '{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done\ncat '{}'\nsleep 60\n",
                seed_path.display(),
                go.display(),
                after_path.display()
            ),
        )
        .expect("replica script");
        script
    }

    /// A shell on its normal screen: 60 lines of scrollback on a 10-row
    /// pane, a line wrapped over three rows, and a coloured prompt with the
    /// cursor moved back into the command being typed.
    #[test]
    fn a_seeded_shell_shows_its_history_screen_and_cursor() {
        if !tmux_available() {
            eprintln!("replica test: tmux not on PATH, skipping");
            return;
        }
        let server = Server::start();
        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("shell.sh");
        std::fs::write(
            &script,
            "i=1; while [ $i -le 60 ]; do echo \"history line $i\"; i=$((i+1)); done\n\
             j=1; while [ $j -le 100 ]; do printf w; j=$((j+1)); done; echo\n\
             printf '\\033[1;32muser@host\\033[0m:\\033[34m~/src\\033[0m$ git commit -m wip'\n\
             printf '\\033[3D'\n\
             sleep 60\n",
        )
        .expect("script");
        server.run("shell", &script, (40, 10));
        wait_until("the prompt", || {
            server.state("shell").starts_with("31,9 alt=0")
        });

        let seed = server.seed("shell");
        let go = dir.path().join("go");
        let replica = replica_script(dir.path(), "replica", &seed, b"", &go);
        server.run("replica", &replica, (40, 10));
        let want = server.view("shell");
        wait_until("the replica to show the seed", || {
            server.state("replica") == want.state
        });
        let got = server.view("replica");
        assert_eq!(got.rows, want.rows, "history and screen, row for row");
        assert_eq!(got.styled, want.styled, "colours");
        assert_eq!(got.state, want.state, "cursor and screen mode");
        // 60 lines, a line wrapped over 3 rows and the prompt: 64 rows, 54
        // of them scrolled into history above the 10-row screen.
        assert!(want.rows.starts_with("history line 1\n"), "{}", want.rows);
        assert_eq!(want.rows.lines().count(), 64, "{}", want.rows);
        assert!(want.state.ends_with("hist=54"), "{}", want.state);

        // The reboot snapshot of the same pane, replayed into a fresh
        // terminal, shows the same rows.
        let snapshot = server
            .mgr
            .capture_normal_buffer("shell", 10_000)
            .expect("snapshot");
        let replay = replica_script(dir.path(), "replayed", &build_replay(&snapshot), b"", &go);
        server.run("replayed", &replay, (40, 10));
        wait_until("the replay", || server.view("replayed").rows == want.rows);
    }

    /// A shell respawned after a reboot continues the old one: the old
    /// session's stored snapshot, then the new shell's own rows. The replica
    /// shows the old rows in its history, directly followed by the new
    /// shell's screen, with the new shell's cursor — no blank rows between,
    /// nothing of the old screen left on the new one.
    #[test]
    fn a_continued_shell_shows_the_old_history_above_its_own() {
        if !tmux_available() {
            eprintln!("replica test: tmux not on PATH, skipping");
            return;
        }
        let server = Server::start();
        let dir = tempfile::tempdir().expect("tempdir");
        let old = dir.path().join("old.sh");
        std::fs::write(
            &old,
            "i=1; while [ $i -le 30 ]; do echo \"old $i\"; i=$((i+1)); done\n\
             printf 'old$ '\nsleep 60\n",
        )
        .expect("old");
        let new = dir.path().join("new.sh");
        std::fs::write(
            &new,
            "i=1; while [ $i -le 5 ]; do echo \"new $i\"; i=$((i+1)); done\n\
             printf 'new$ '\nsleep 60\n",
        )
        .expect("new");
        server.run("old", &old, (40, 10));
        server.run("new", &new, (40, 10));
        wait_until("both prompts", || {
            server.state("old").starts_with("5,9 alt=0") && server.state("new").starts_with("5,5")
        });

        let snapshot = server
            .mgr
            .capture_normal_buffer("old", 10_000)
            .expect("snapshot");
        let earlier = earlier_history(&snapshot, 10_000).expect("history");
        let target = server
            .mgr
            .seed_target("new")
            .expect("lookup")
            .expect("session exists");
        let seed = server
            .mgr
            .capture_seed(&target.pane_id, SEED_HISTORY_LINES, &[])
            .expect("capture");
        let bytes = with_earlier(
            build_seed(&seed.modes, &seed.content),
            &earlier,
            seed.modes.height,
        );
        let go = dir.path().join("go");
        let replica = replica_script(dir.path(), "continued", &bytes, b"", &go);
        server.run("continued", &replica, (40, 10));
        let (old_view, new_view) = (server.view("old"), server.view("new"));
        wait_until("the replica", || {
            server.state("continued").starts_with("5,5 alt=0")
        });
        let got = server.view("continued");
        assert_eq!(
            got.rows,
            format!("{}{}", old_view.rows, new_view.rows),
            "the old rows, then the new shell's"
        );
        assert_eq!(old_view.rows.lines().count(), 31);
        assert!(got.state.ends_with("hist=31"), "{}", got.state);
    }

    /// A shell inside a full-screen program (here a stand-in for less: it
    /// switches with `?1049h`, draws a frame and a status bar and parks the
    /// cursor). The seed reproduces the frame; when the program leaves, the
    /// replica shows the shell's screen, history and cursor exactly as the
    /// original does — nothing of the frame left behind.
    #[test]
    fn a_seeded_shell_inside_a_full_screen_program_survives_leaving_it() {
        if !tmux_available() {
            eprintln!("replica test: tmux not on PATH, skipping");
            return;
        }
        let server = Server::start();
        let dir = tempfile::tempdir().expect("tempdir");
        let go = dir.path().join("go");
        let after: &[u8] = b"\x1b[?1049l\r\nuser@host:~$ ";
        let after_path = dir.path().join("leave.bin");
        std::fs::write(&after_path, after).expect("after");
        let script = dir.path().join("pager.sh");
        std::fs::write(
            &script,
            // History, then a `clear` (tmux keeps the cleared screen in its
            // history), so the prompt the program starts from sits on row 1
            // with blank rows below it: the cursor the shell gets back is
            // not where the normal rows end.
            format!(
                "i=1; while [ $i -le 30 ]; do echo \"before $i\"; i=$((i+1)); done\n\
                 printf '\\033[H\\033[2J'\n\
                 echo 'after clear'\n\
                 printf 'user@host:~$ less notes.txt'\n\
                 printf '\\033[?1049h\\033[H'\n\
                 printf 'FRAME top\\r\\nsecond line\\r\\n\\033[10;1H\\033[7mnotes.txt (END)\\033[0m'\n\
                 printf '\\033[5;3H'\n\
                 while [ ! -e '{}' ]; do sleep 0.05; done\n\
                 cat '{}'\n\
                 sleep 60\n",
                go.display(),
                after_path.display()
            ),
        )
        .expect("script");
        server.run("pager", &script, (40, 10));
        wait_until("the program's frame", || {
            server.state("pager").starts_with("2,4 alt=1")
        });

        let seed = server.seed("pager");
        let replica = replica_script(dir.path(), "replica", &seed, after, &go);
        server.run("replica", &replica, (40, 10));
        let want = server.view("pager");
        wait_until("the replica to show the frame", || {
            server.state("replica") == want.state
        });
        let got = server.view("replica");
        assert_eq!(got.rows, want.rows, "the frame (and the history above it)");
        assert_eq!(got.styled, want.styled, "colours");
        assert_eq!(got.state, want.state, "cursor and screen mode");
        let saved = |id: &str| server.tmux(&["capture-pane", "-p", "-a", "-t", id]);
        assert_eq!(
            saved("replica"),
            saved("pager"),
            "the normal screen under it"
        );

        // Leave the program in both: the shell's next prompt follows.
        std::fs::write(&go, b"").expect("go");
        let left =
            |view: &View| view.state.contains("alt=0") && view.rows.matches('$').count() >= 2;
        wait_until("both to leave the program", || {
            left(&server.view("pager")) && left(&server.view("replica"))
        });
        let (want, got) = (server.view("pager"), server.view("replica"));
        assert_eq!(got.rows, want.rows, "history and screen after leaving");
        assert_eq!(got.styled, want.styled, "colours after leaving");
        assert_eq!(got.state, want.state, "cursor after leaving");
        assert!(!got.rows.contains("FRAME"), "{}", got.rows);
        assert!(
            got.rows.contains("before 1\n")
                && got
                    .rows
                    .contains("after clear\nuser@host:~$ less notes.txt\nuser@host:~$\n"),
            "{}",
            got.rows
        );
        assert!(want.state.starts_with("13,2 alt=0"), "{}", want.state);
    }

    /// What a deep seed costs on the Rust side and in a terminal, on a
    /// realistic pane at tmux's full history (120 × 40, 90 000+ rows of
    /// agent-like output): the capture as the seed takes it
    /// (`capture_seed_window`), building the seed bytes, and — tmux standing
    /// in for Ghostty as the VT parser — how long a second pane takes to
    /// parse it. The capture and the build run under the route's hold; the
    /// parse does not (`raum_grid_feed` only queues the bytes). Run with
    /// `cargo test -p raum --lib deep_seed_bench -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark: run with --ignored --nocapture"]
    fn deep_seed_bench() {
        if !tmux_available() {
            eprintln!("deep seed bench: tmux not on PATH, skipping");
            return;
        }
        let server = Server::start();
        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("fill.sh");
        std::fs::write(
            &script,
            "awk 'BEGIN { for (i = 1; i <= 105000; i++) printf \"\\033[1;3%dm\u{25cf} step %06d\\033[0m \\033[2m\u{2502}\\033[0m reading src/components/terminal-grid/pane-%d.tsx \\033[36m(+%d \u{2212}%d)\\033[0m \u{7d42}\u{7aef} lorem ipsum dolor sit amet\\n\", i % 7 + 1, i, i % 97, i % 13, i % 5 }'\n\
             sleep 600\n",
        )
        .expect("script");
        server.run("full", &script, (120, 40));
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut last = (0, Instant::now());
        let target = loop {
            let target = server
                .mgr
                .seed_target("full")
                .expect("lookup")
                .expect("session");
            if target.history_size != last.0 {
                last = (target.history_size, Instant::now());
            } else if target.history_size >= 90_000 && last.1.elapsed() > Duration::from_millis(300)
            {
                break target;
            }
            assert!(Instant::now() < deadline, "history never filled");
            std::thread::sleep(Duration::from_millis(50));
        };
        if server.mgr.capture_takes_row_formats(&target.pane_id) {
            for window in [20_000, 50_000, 100_000] {
                let target = server
                    .mgr
                    .seed_target("full")
                    .expect("lookup")
                    .expect("session");
                let started = Instant::now();
                let mut head = server
                    .mgr
                    .capture_seed_head(&target.pane_id, window, target.history_size, target.width)
                    .expect("head")
                    .expect("a head");
                let head_rows = crlf_rows(&std::mem::take(&mut head.content));
                let before = started.elapsed();
                let started = Instant::now();
                let rest = server
                    .mgr
                    .capture_seed_after(&target.pane_id, &head, &[])
                    .expect("after");
                let cut = started.elapsed();
                let bytes = build_seed_after(&rest.modes, &head_rows, &rest.content);
                let held = started.elapsed();
                #[allow(clippy::cast_precision_loss)]
                let mib = bytes.len() as f64 / (1024.0 * 1024.0);
                eprintln!(
                    "deep seed bench [two-phase]: window {window:>6}: before the hold {:>4} ms \
                     (capture + rows); held {:>4} ms (cut {:>3} ms + build), seed {mib:.1} MiB",
                    before.as_millis(),
                    held.as_millis(),
                    cut.as_millis(),
                );
            }
        }
        for window in [SEED_HISTORY_LINES, 20_000, 50_000, 100_000] {
            let started = Instant::now();
            let seed = server
                .mgr
                .capture_seed_window(&target.pane_id, window, target.history_size, &[])
                .expect("capture");
            let captured = started.elapsed();
            let started = Instant::now();
            let bytes = build_seed(&seed.modes, &seed.content);
            let built = started.elapsed();
            let path = dir.path().join(format!("seed-{window}.bin"));
            std::fs::write(&path, &bytes).expect("seed file");
            let id = format!("parse-{window}");
            let parse_script = dir.path().join(format!("{id}.sh"));
            std::fs::write(
                &parse_script,
                format!("cat '{}'\nsleep 600\n", path.display()),
            )
            .expect("parse script");
            let started = Instant::now();
            server.run(&id, &parse_script, (120, 40));
            let want = seed.modes.history_size.min(window);
            let deadline = Instant::now() + Duration::from_secs(120);
            while server
                .mgr
                .seed_target(&id)
                .ok()
                .flatten()
                .is_none_or(|t| t.history_size < want.min(90_000))
            {
                assert!(Instant::now() < deadline, "replica never parsed the seed");
                std::thread::sleep(Duration::from_millis(10));
            }
            let parsed = started.elapsed();
            let _ = server.mgr.kill_session(&id);
            #[allow(clippy::cast_precision_loss)]
            let mib = |n: usize| n as f64 / (1024.0 * 1024.0);
            eprintln!(
                "deep seed bench: window {window:>6}: capture {:>4} ms ({:.1} MiB), \
                 build {:>3} ms ({:.1} MiB, capacity {:.1} MiB), tmux parse {:>5} ms",
                captured.as_millis(),
                mib(seed.content.len()),
                built.as_millis(),
                mib(bytes.len()),
                mib(bytes.capacity()),
                parsed.as_millis(),
            );
        }
    }
}
