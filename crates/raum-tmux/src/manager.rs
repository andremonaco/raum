//! TmuxManager — owns the `-L raum` socket.
//!
//! Covers §3.1/§3.6 of the raum-bootstrap change:
//! - session CRUD over the `-L raum` socket
//! - launch-time recovery with eager concurrent attach
//!
//! Nothing here kills a session by age: a live session raum does not know is
//! adopted and shown (`terminal::reconcile`), never reaped.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use raum_core::config::TMUX_HISTORY_LIMIT;

use crate::bounded::{OutputWithin, TmuxTimeouts, output_within};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::warn;

pub const RAUM_TMUX_SOCKET: &str = "raum";

/// What a harness session runs until its harness is launched into it
/// ([`TmuxManager::new_session`] with an initial command): no output, never
/// exits. Portable — macOS's BSD `sleep` rejects `sleep infinity`.
pub const PLACEHOLDER_COMMAND: &str = "tail -f /dev/null";

/// Working directory of every tmux client raum starts, and so of the server
/// the first of them starts: one that cannot be deleted under it. Panes get
/// their own directory from `-c`.
pub(crate) const SERVER_DIR: &str = "/";

/// What a pane runs, from [`TmuxManager::pane_launch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneLaunch {
    /// Its program has exited (the pane is kept by `remain-on-exit`).
    pub dead: bool,
    /// The command it was last started with (`new-session` or
    /// `respawn-pane`), as tmux reports it (tmux 3.x wraps it in quotes).
    pub start_command: String,
}

impl PaneLaunch {
    /// The pane still runs [`PLACEHOLDER_COMMAND`]: no harness was launched
    /// into it yet.
    #[must_use]
    pub fn is_placeholder(&self) -> bool {
        self.start_command.trim().trim_matches('"') == PLACEHOLDER_COMMAND
    }
}

/// Default tmux socket name for the running instance.
///
/// An explicit `RAUM_TMUX_SOCKET` wins (used by integration tests and power
/// users). Otherwise the socket follows the active instance namespace
/// (`raum`, `raum-dev`, …) so a `task dev` build and a release install never
/// share a tmux server — and therefore never fight over each other's agent
/// sessions. See [`raum_core::paths::instance_name`].
#[must_use]
pub fn default_socket_name() -> String {
    if let Ok(explicit) = std::env::var("RAUM_TMUX_SOCKET") {
        if !explicit.is_empty() {
            return explicit;
        }
    }
    raum_core::paths::instance_name()
}

/// The tmux style `fg=#rrggbb,bg=#rrggbb`, or `None` unless both colours are
/// exactly `#rrggbb` (lower-cased): it goes into a command chain that must
/// not fail ([`TmuxManager::set_default_colors`]).
fn window_style(foreground: &str, background: &str) -> Option<String> {
    let color = |value: &str| {
        let hex = value.strip_prefix('#')?;
        (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| format!("#{}", hex.to_ascii_lowercase()))
    };
    let (fg, bg) = (color(foreground)?, color(background)?);
    Some(format!("fg={fg},bg={bg}"))
}

/// True when a tmux server's argv is the pre-0.1.13 disclaimed birth.
///
/// tmux servers carry the argv of the client that forked them, so the birthing
/// command is readable off the running process. Only the legacy form is a bare
/// `start-server`; every other birth raum performs chains further commands
/// after a `;`. Split out from
/// [`TmuxManager::server_born_legacy_disclaimed`] so both directions are
/// testable — the positive case cannot be staged against a live server, because
/// a bare `start-server` reaps itself under `exit-empty` before anything can
/// observe it (which is exactly why the legacy birth was unreliable).
fn is_legacy_birth_argv(argv: &str) -> bool {
    let argv = argv.trim();
    !argv.contains(';') && argv.ends_with("start-server")
}

/// True when a tmux command's stderr means "there is no live server on this
/// socket" — the cold-socket condition the boot recovery path treats as an
/// empty session list rather than a hard error.
///
/// tmux phrases this several ways depending on *when* the client notices the
/// server is gone:
/// - `no server running on <socket>` — the socket file is absent (clean cold start).
/// - `error connecting to <socket> (...)` — the socket file exists but nothing
///   is listening (stale socket, e.g. after a crash).
/// - `server exited unexpectedly` / `lost server` — the client connected to a
///   socket whose server is dying/just died and the connection dropped mid-
///   command. This is a race seen right after `kill-server`, and notably on
///   slower CI runners, where the window between the
///   server's exit and the socket teardown is wide enough to hit.
///
/// All four are functionally "no live sessions" for recovery purposes. A
/// call that timed out (`TmuxError::Timeout`) is none of them: a server that
/// does not answer is not a cold one.
fn is_no_server_stderr(stderr: &str) -> bool {
    stderr.contains("no server running")
        || stderr.contains("error connecting")
        || stderr.contains("server exited unexpectedly")
        || stderr.contains("lost server")
}

#[derive(Debug, Error)]
pub enum TmuxError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("tmux exited non-zero: {status} stderr={stderr}")]
    NonZero { status: i32, stderr: String },
    #[error("parse: {0}")]
    Parse(String),
    /// The call did not finish within its budget and was killed
    /// (`bounded::output_within`). Says nothing about the session: it may
    /// be alive. Never treat it as "gone".
    #[error("tmux did not answer within {after:?}: {command}")]
    Timeout { command: String, after: Duration },
}

impl TmuxError {
    /// The call ran out of time ([`TmuxError::Timeout`]): tmux did not
    /// answer, which says nothing about whether the session exists.
    #[must_use]
    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout { .. })
    }

    /// tmux answered that the target is not there: it cannot find the
    /// session (or pane), or no server runs on the socket at all (a cold
    /// socket, a server that just exited). Never a timeout: a server that
    /// does not answer says nothing about what exists.
    #[must_use]
    pub fn is_gone(&self) -> bool {
        matches!(self, Self::NonZero { stderr, .. } if is_missing_target_stderr(stderr))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmuxSession {
    pub id: String,
    pub created_unix: u64,
    pub width: u32,
    pub height: u32,
}

/// Plain-text capture of a pane for the global search panel and Copy All,
/// bounded to the newest history rows (see
/// [`TmuxManager::capture_pane_text_tail`]): decoded UTF-8 with ANSI escapes
/// stripped (tmux is asked for plain output by omitting `-e`), ready to split
/// on `\n` and match without parsing terminal escapes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneTextTail {
    /// The normal buffer as plain text: history and screen, or — while the
    /// pane is on the alternate screen — the normal screen saved under it.
    pub normal: String,
    /// While the pane is on the alternate screen: its history and visible
    /// frame as plain text.
    pub alternate: Option<String>,
    /// Row of the pane's whole history + screen (counted from the oldest
    /// history row) that the first line of `normal` is.
    pub normal_first_row: usize,
    /// The same for `alternate`.
    pub alternate_first_row: usize,
}

/// One pane as a person sees it: see [`TmuxManager::capture_screens`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneScreen {
    /// Window title the inner program set. tmux reports the host name for a
    /// pane whose program never set one.
    pub title: String,
    /// Visible rows as plain text, LF-separated.
    pub text: String,
}

static SCREEN_CAPTURE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Split [`TmuxManager::capture_screens`] output into per-pane records. Each
/// record is a `<marker>\t<index>\t<session>\t<title>` line followed by that pane's
/// rows.
fn parse_screens(output: &str, marker: &str, ids: &[&str]) -> HashMap<String, PaneScreen> {
    let mut screens = HashMap::new();
    let mut current: Option<(usize, PaneScreen)> = None;
    let mut flush = |entry: Option<(usize, PaneScreen)>| {
        if let Some((index, screen)) = entry
            && let Some(id) = ids.get(index)
        {
            screens.insert((*id).to_string(), screen);
        }
    };
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix(marker).and_then(|r| r.strip_prefix('\t')) {
            flush(current.take());
            let mut fields = rest.splitn(3, '\t');
            let index = fields.next().and_then(|i| i.parse::<usize>().ok());
            let session = fields.next().unwrap_or("");
            let title = fields.next().unwrap_or("");
            // tmux resolves a target that matches nothing to whatever
            // session it considers current instead of failing, so a pane
            // that died would come back wearing another pane's screen.
            // Keep a record only when tmux answered for the session asked.
            current = index
                .filter(|i| ids.get(*i).is_some_and(|id| *id == session))
                .map(|i| {
                    (
                        i,
                        PaneScreen {
                            title: title.to_string(),
                            text: String::new(),
                        },
                    )
                });
        } else if let Some((_, screen)) = current.as_mut() {
            screen.text.push_str(line);
            screen.text.push('\n');
        }
    }
    flush(current.take());
    screens
}

/// Live per-pane context used to synthesize a tab label for shell panes.
/// Harness panes also read this so they can surface tmux pane/window titles
/// that the inner CLI publishes via terminal title escapes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PaneContext {
    /// `#{pane_current_command}` — the foreground command tmux sees running in
    /// the pane (e.g. `zsh`, `vim`, `node`). Empty when tmux hasn't resolved
    /// it yet.
    pub current_command: String,
    /// `#{pane_current_path}` — absolute cwd of the foreground process. Empty
    /// when tmux hasn't resolved it yet.
    pub current_path: String,
    /// `#{pane_title}` — tmux pane title, typically set by the program inside
    /// the pane via OSC 0/2. Empty when the pane has not published a title.
    pub pane_title: String,
    /// `#{window_name}` — tmux window name. Harness CLIs sometimes still leave
    /// a useful hint here even when the pane title is empty.
    pub window_name: String,
}

/// How long a batched pane-death listing stays usable for
/// [`TmuxManager::check_pane_dead_polled`]. Deliberately shorter than the
/// 300 ms monitor tick, so a single pane still gets a fresh answer every tick
/// while N panes on independent timers collapse to ~1–2 tmux forks per tick
/// instead of N.
const DEAD_POLL_CACHE_TTL: Duration = Duration::from_millis(200);

/// Field separator for every batched `list-panes -a` format.
///
/// A tab, not the ASCII unit separator it reads like it should be: tmux 3.4
/// (what Debian and Ubuntu ship) runs list output through
/// `utf8_stravisx(VIS_OCTAL|…)`, which rewrites a literal `\x1f` into the
/// four printable characters `\037` — every split then misses and the whole
/// listing parses as zero rows. tmux 3.7 passes the byte through untouched,
/// so the breakage is invisible on a Homebrew tmux. Tab survives verbatim on
/// both. Parsers below bound the damage from a tab inside a free-form value
/// (a pane title, a path) by splitting a fixed number of times and letting
/// the last field keep the remainder.
const SEP: char = '\t';

/// `list-panes -a` format backing [`TmuxManager::check_pane_dead_polled`].
const DEAD_POLL_FORMAT: &str = "#{session_name}\t#{pane_dead}\t#{pane_dead_status}";

/// After a batched listing timed out, the pane-death polls answer "not
/// answered" from memory for this long instead of each waiting out its own
/// budget against a tmux that is not answering.
const DEAD_POLL_TIMEOUT_BACKOFF: Duration = Duration::from_secs(2);

/// What [`TmuxManager::check_pane_dead_polled`] shares between monitors.
/// The listing itself runs outside the lock; a monitor that finds one in
/// flight waits on `done` for its answer instead of listing again.
#[derive(Debug, Default)]
struct DeadCache {
    poll: Mutex<DeadPoll>,
    done: Condvar,
}

#[derive(Debug, Default)]
struct DeadPoll {
    /// The last batched listing and when it was taken. `None` inside the
    /// map means the pane is still running.
    listing: Option<(Instant, HashMap<String, Option<i32>>)>,
    /// A monitor is listing right now.
    in_flight: bool,
    /// The last listing timed out: when, and the error to answer.
    timed_out: Option<(Instant, String, Duration)>,
}

#[derive(Debug, Clone)]
pub struct TmuxManager {
    pub socket: String,
    pub binary: PathBuf,
    /// macOS TCC policy for the server birth — see
    /// [`set_disclaim_tcc`](Self::set_disclaim_tcc). Shared across clones so
    /// the startup sync reaches every holder of the manager; only consulted at
    /// the moment the server is born.
    disclaim_tcc: Arc<AtomicBool>,
    /// Last batched pane-death listing + when it was taken. Shared across
    /// clones so every pane-death monitor draws from one refresh.
    dead_cache: Arc<DeadCache>,
    /// Whether this tmux expands formats in `capture-pane -S`/`-E`
    /// ([`Self::capture_takes_row_formats`]); asked once, shared by clones.
    row_formats: Arc<std::sync::OnceLock<bool>>,
    /// The budget of each tmux call ([`crate::bounded`]).
    pub timeouts: TmuxTimeouts,
    /// The terminals' default colours as a tmux style, `fg=#rrggbb,bg=#rrggbb`
    /// ([`Self::set_default_colors`]); `None` until raum's theme is known.
    /// Shared across clones.
    default_colors: Arc<Mutex<Option<String>>>,
}

impl Default for TmuxManager {
    fn default() -> Self {
        Self {
            socket: default_socket_name(),
            binary: PathBuf::from("tmux"),
            disclaim_tcc: Arc::new(AtomicBool::new(false)),
            dead_cache: Arc::default(),
            row_formats: Arc::default(),
            timeouts: TmuxTimeouts::default(),
            default_colors: Arc::default(),
        }
    }
}

impl TmuxManager {
    /// Explicit socket + binary constructor (integration tests pass a unique socket).
    #[must_use]
    pub fn with_socket(socket: impl Into<String>) -> Self {
        Self {
            socket: socket.into(),
            binary: PathBuf::from("tmux"),
            disclaim_tcc: Arc::new(AtomicBool::new(false)),
            dead_cache: Arc::default(),
            row_formats: Arc::default(),
            timeouts: TmuxTimeouts::default(),
            default_colors: Arc::default(),
        }
    }

    /// The same manager with other call budgets (tests: a fake tmux that
    /// hangs, answered in milliseconds rather than the real budgets).
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: TmuxTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Set the macOS TCC responsibility policy applied when the tmux server is
    /// born (`config.toml` → `terminals.disclaim_tcc_responsibility`).
    ///
    /// `false` (default) leaves raum.app as the TCC "responsible process" for
    /// every shell under the server, so App Data prompts name raum — a
    /// Developer-ID-signed identity TCC can pin a decision to, and one that
    /// Full Disk Access can silence for good. `true` disclaims, making the
    /// server its own responsible process (prompts name `tmux`).
    ///
    /// Consulted only at server birth, so this has no effect on a server that
    /// is already running — the socket has to go cold first. A no-op off macOS.
    pub fn set_disclaim_tcc(&self, on: bool) {
        self.disclaim_tcc.store(on, Ordering::Relaxed);
    }

    /// Tell tmux the terminals' default colours (`#rrggbb` each), as raum's
    /// theme paints them. tmux answers a program's OSC 10/11 query (what are
    /// the default foreground and background?) itself, and with only a
    /// control client attached it knows no colours and answers black for
    /// both: Codex then shades its composer for a dark background, and Claude
    /// Code's "match terminal" theme picks its dark palette, on a light theme
    /// too. tmux answers from the global `window-style`; a control client
    /// draws nothing, so the option changes nothing else.
    ///
    /// Only records them, which is cheap: every new session's chain sets
    /// them ([`Self::new_session_with_env`]; a `-g` option set on a server
    /// born just for it is lost when that server exits empty), and
    /// [`Self::apply_default_colors`] sets them on the live server. Returns
    /// whether they changed, i.e. whether that call is due. Colours that are
    /// not `#rrggbb` are ignored. A program already running keeps the answer
    /// it got; one started later (Codex in a shell pane) gets the new one.
    pub fn set_default_colors(&self, foreground: &str, background: &str) -> bool {
        let Some(style) = window_style(foreground, background) else {
            return false;
        };
        let mut current = self
            .default_colors
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if current.as_deref() == Some(style.as_str()) {
            return false;
        }
        *current = Some(style);
        true
    }

    /// Set the colours [`Self::set_default_colors`] recorded last on the live
    /// server (nothing when none runs). Blocks on a tmux call. Reads them
    /// when it runs, so of two racing calls the later colours win.
    pub fn apply_default_colors(&self) {
        if let Some(style) = self.default_colors_style() {
            self.run_quiet(&["set-option", "-g", "window-style", &style]);
        }
    }

    /// The style [`Self::set_default_colors`] recorded last.
    fn default_colors_style(&self) -> Option<String> {
        self.default_colors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// True when the live server on this socket was born by the *legacy*
    /// disclaimed spawn — the pre-0.1.13 `birth_server`, which ran a bare
    /// `start-server` and left the server as its own TCC responsible process.
    ///
    /// Such a server makes macOS attribute every pane's app-data access to
    /// `tmux` rather than raum.app, and no amount of updating raum fixes it:
    /// responsibility is fixed at birth and the server outlives the app. The
    /// only cure is a cold server, which costs the user their live sessions —
    /// so raum has to *find* these and ask, never assume.
    ///
    /// Detection is the server's own argv, which tmux inherits from whichever
    /// client forked it:
    ///
    /// | Born by                         | argv                                          |
    /// |---------------------------------|-----------------------------------------------|
    /// | legacy disclaim (pre-0.1.13)    | `tmux -L raum start-server`                   |
    /// | current disclaim (opt-in)       | `… start-server ; set-option -s exit-empty …` |
    /// | normal lazy birth               | `… start-server ; set-option … ; new-session …`|
    ///
    /// So "no `;` and ends with `start-server`" identifies exactly the legacy
    /// shape. Any error — no server, no `ps`, unparsable pid — answers `false`:
    /// this drives a prompt to destroy sessions, so it must never fire on a
    /// guess.
    #[must_use]
    pub fn server_born_legacy_disclaimed(&self) -> bool {
        let Some(pid) = self.server_pid() else {
            return false;
        };
        let Ok(out) = Command::new("ps")
            .args(["-o", "command=", "-p", &pid.to_string()])
            .output_within(self.timeouts.call)
        else {
            return false;
        };
        if !out.status.success() {
            return false;
        }
        is_legacy_birth_argv(&String::from_utf8_lossy(&out.stdout))
    }

    /// PID of the server currently listening on this socket, or `None` when
    /// nothing is (or tmux answered something unparsable).
    fn server_pid(&self) -> Option<u32> {
        let out = self
            .cmd()
            .args(["display-message", "-p", "#{pid}"])
            .output_within(self.timeouts.call)
            .ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }

    /// Version of the server currently listening on this socket (`#{version}`:
    /// `3.6a`, `3.7b`, `next-3.8`), or `None` when nothing is. Distinct from
    /// [`Self::client_version`] — after a package upgrade the two diverge
    /// until the server is reborn.
    #[must_use]
    pub fn server_version(&self) -> Option<String> {
        let out = self
            .cmd()
            .args(["display-message", "-p", "#{version}"])
            .output_within(self.timeouts.call)
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!v.is_empty()).then_some(v)
    }

    /// Version of the tmux binary itself (`tmux -V`, prefix stripped) — what a
    /// freshly born server would run.
    #[must_use]
    pub fn client_version(&self) -> Option<String> {
        let out = Command::new(&self.binary)
            .arg("-V")
            .output_within(self.timeouts.call)
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout);
        let s = s.trim();
        let v = s.strip_prefix("tmux ").unwrap_or(s).to_string();
        (!v.is_empty()).then_some(v)
    }

    /// §3.1 — tear down the entire `-L raum` tmux server. Returns Ok(()) if no
    /// server was running in the first place.
    pub fn kill_server(&self) -> Result<(), TmuxError> {
        let out = self
            .cmd()
            .arg("kill-server")
            .output_within(self.timeouts.server)?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if is_no_server_stderr(&stderr) {
                return Ok(());
            }
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: stderr.into_owned(),
            });
        }
        Ok(())
    }

    /// Apply the server-wide options that keep tmux out of the way of the
    /// program in each pane without flattening tmux's normal and alternate
    /// buffers into one surface: no prefix key, no status bar, zero escape
    /// delay, focus events passed through, no title escapes.
    ///
    /// Idempotent: tmux's `set` clobbers prior values, so calling this on
    /// every launch is safe even when the server is already running.
    pub fn apply_server_options(&self) -> Result<(), TmuxError> {
        // One chained invocation: six separate `tmux set-option` spawns cost
        // six process launches and six socket handshakes on every launch.
        self.run_quiet(&[
            // `set-option -g prefix None` is sufficient on its own: with no
            // prefix key, no key-table binding can fire from a user
            // keystroke. We deliberately do NOT follow up with `unbind-key
            // -a` — that deletes the `prefix` and `root` key-tables
            // entirely, after which any later tmux op (including ones inside
            // `attach-session`'s key-dispatch path) that touches a missing
            // table emits `table prefix doesn't exist` on the parent's
            // stderr.
            "set-option",
            "-g",
            "prefix",
            "None",
            ";",
            // Zero ESC delay. Ink/Codex/vim depend on fast Esc detection.
            "set-option",
            "-s",
            "escape-time",
            "0",
            ";",
            // Hide the status bar — we don't need it stealing a row of
            // viewport.
            "set-option",
            "-g",
            "status",
            "off",
            ";",
            // Forward `\e[I` / `\e[O` from the attached client through to the
            // inner process when it has requested DECSET 1004. With this off,
            // tmux silently drops those bytes and harnesses (Claude Code,
            // Codex, vim's `:set autoread`, etc.) never see focus
            // transitions — and `claude doctor` flags the misconfiguration.
            "set-option",
            "-g",
            "focus-events",
            "on",
            ";",
            // Don't emit DECSLRM / xterm title escapes from tmux.
            "set-option",
            "-g",
            "set-titles",
            "off",
        ]);
        Ok(())
    }

    /// Fire-and-forget tmux invocation used for idempotent option setters.
    /// Captures stderr and routes any unexpected output through `tracing::warn!`
    /// keyed by the subcommand, instead of inheriting it onto the parent
    /// process's stderr (where it would surface in the dev console).
    /// Cold-socket / dead-server lines (see [`is_no_server_stderr`]) are
    /// expected during early bootstrap and are swallowed silently.
    fn run_quiet(&self, args: &[&str]) {
        let out = match self.cmd().args(args).output_within(self.timeouts.call) {
            Ok(o) => o,
            Err(e) => {
                warn!(args = ?args, error = %e, "tmux invocation failed to spawn");
                return;
            }
        };
        if out.status.success() {
            return;
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        let trimmed = stderr.trim();
        if trimmed.is_empty() || is_no_server_stderr(trimmed) {
            return;
        }
        warn!(args = ?args, stderr = %trimmed, "tmux invocation reported error");
    }

    pub fn list_sessions(&self) -> Result<Vec<TmuxSession>, TmuxError> {
        let out = self
            .cmd()
            .args([
                "list-sessions",
                "-F",
                "#{session_name}\t#{session_created}\t#{window_width}\t#{window_height}",
            ])
            .output_within(self.timeouts.call)?;
        if !out.status.success() {
            // tmux returns 1 when no server is running — treat as empty.
            let stderr = String::from_utf8_lossy(&out.stderr);
            if is_no_server_stderr(&stderr) {
                return Ok(vec![]);
            }
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: stderr.into_owned(),
            });
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        Ok(Self::parse_sessions(&stdout))
    }

    /// Defensive parser for the `list-sessions -F ...` output. Skips blank lines
    /// and lines missing the mandatory session name; fills in defaults for
    /// missing / unparsable numeric fields rather than erroring out. This keeps
    /// recovery resilient against tmux versions that occasionally emit extra
    /// warning lines on stdout.
    fn parse_sessions(stdout: &str) -> Vec<TmuxSession> {
        let mut out = Vec::new();
        for raw in stdout.lines() {
            let line = raw.trim_end_matches('\r');
            if line.trim().is_empty() {
                continue;
            }
            let mut parts = line.split('\t');
            let Some(id) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let created = parts
                .next()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or_default();
            let width = parts
                .next()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(80);
            let height = parts
                .next()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(24);
            out.push(TmuxSession {
                id: id.to_string(),
                created_unix: created,
                width,
                height,
            });
        }
        out
    }

    /// Spawn a detached tmux session. If `initial_command` is `Some`, the
    /// session is created with a silent placeholder (`tail -f /dev/null`) — the
    /// caller is expected to call [`Self::respawn_with`] to launch the real
    /// process once the PTY bridge is attached. This guarantees the harness's
    /// banner is rendered into a viewport tmux already knows about, so the
    /// attached client picks it up on its first refresh.
    ///
    /// If `initial_command` is `None`, the user's default login shell runs.
    ///
    /// `initial_size` sets the pane dimensions before the harness boots, so a
    /// TUI sees the real cols/rows on its very first paint. Passing `None`
    /// falls back to a roomy 200×50 default; the attached client will resize
    /// the pane to match the PTY's true size as soon as the bridge attaches.
    pub fn new_session(
        &self,
        id: &str,
        cwd: &std::path::Path,
        initial_command: Option<&str>,
        initial_size: Option<(u32, u32)>,
    ) -> Result<(), TmuxError> {
        self.new_session_with_env(id, cwd, initial_command, initial_size, &[])
    }

    /// Variant of [`Self::new_session`] that injects additional environment
    /// variables into the spawned session via tmux's `-e KEY=VALUE` flag. Used
    /// by the harness notification wiring to export `RAUM_SESSION=<session_id>`
    /// so the hook script embeds the session id in every event.
    pub fn new_session_with_env(
        &self,
        id: &str,
        cwd: &std::path::Path,
        initial_command: Option<&str>,
        initial_size: Option<(u32, u32)>,
        env: &[(&str, &str)],
    ) -> Result<(), TmuxError> {
        // Pre-size the window via `new-session -x -y` so the harness's first
        // paint lands at the real geometry. This is the only point at which
        // tmux accepts an absolute window size without `window-size manual`
        // already being set, and it's required even when manual is set
        // because the post-creation `resize-window` then matches the existing
        // size (no-op, but consistent).
        // macOS, opt-in: birth the tmux server with its TCC responsibility
        // disclaimed *before* the `new-session` below can lazily fork a
        // non-disclaimed one. Sequoia charges a pane's foreign app-data reads
        // (`docker`, `pulumi`, …) to the responsible process of the server that
        // parents every shell; disclaiming moves that from raum.app to `tmux`.
        //
        // Off by default because the Homebrew `tmux` is ad-hoc signed, so TCC
        // has no durable identity to pin an "Allow" to and re-prompts forever —
        // whereas raum.app is Developer-ID signed and can simply be granted
        // Full Disk Access once. See `terminals.disclaim_tcc_responsibility`.
        //
        // No-op if a server is already running, and on non-macOS. Best-effort:
        // on failure we fall through to the inline `start-server` below
        // (inherited responsibility) rather than block pane creation.
        if self.disclaim_tcc.load(Ordering::Relaxed) {
            if let Err(e) =
                crate::disclaim::birth_server(&self.binary, &self.socket, self.timeouts.server)
            {
                warn!(
                    error = %e,
                    "disclaimed tmux server birth failed; TCC prompts may still appear"
                );
            }
        }

        let (init_cols, init_rows) = initial_size.unwrap_or((200, 50));
        let init_cols_str = init_cols.to_string();
        let init_rows_str = init_rows.to_string();
        let history_limit_str = TMUX_HISTORY_LIMIT.to_string();

        let mut cmd = self.cmd();
        cmd.args([
            "start-server",
            ";",
            "set-option",
            "-g",
            "history-limit",
            &history_limit_str,
            ";",
        ]);
        // The theme's colours, for the programs that ask
        // (`set_default_colors`). Only ever `fg=#rrggbb,bg=#rrggbb`
        // (`window_style`), an option every tmux raum runs on knows, so it
        // cannot fail the chain.
        if let Some(style) = self.default_colors_style() {
            cmd.args(["set-option", "-g", "window-style", &style, ";"]);
        }
        cmd.args([
            "new-session",
            "-d",
            "-s",
            id,
            "-c",
            cwd.to_string_lossy().as_ref(),
            "-x",
            &init_cols_str,
            "-y",
            &init_rows_str,
        ]);
        // Export TERM=xterm-256color to the session's processes. The control
        // client also runs with this TERM; matching them keeps capability
        // negotiation consistent end-to-end.
        cmd.arg("-e").arg("TERM=xterm-256color");
        for (k, v) in env {
            cmd.arg("-e").arg(format!("{k}={v}"));
        }
        if initial_command.is_some() {
            // Produces no terminal output and never exits, so tmux keeps the
            // pane alive until `respawn-pane` swaps in the real process.
            cmd.arg(PLACEHOLDER_COMMAND);
        }
        let out = cmd.output_within(self.timeouts.server)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        // Post-creation options, chained into one invocation instead of four
        // separate spawns. The per-window history-limit that used to run here
        // is gone: the `set-option -g history-limit` above executes in the
        // same chain *before* `new-session`, so the fresh window inherits it.
        //
        // ponytail: kept as a second tmux call rather than folded into the
        // creation chain above. tmux aborts a command list at the first
        // failure, so an option this build doesn't know (e.g. `window-size`
        // on tmux < 2.9) would both skip the rest and turn a successful
        // session creation into an `Err` — leaving an untracked live session.
        // `run_quiet` keeps these best-effort, which is the existing contract.
        self.run_quiet(&[
            "set-option",
            "-t",
            id,
            "remain-on-exit",
            "on",
            ";",
            // Pin the window size to whatever raum drives via `resize-window`,
            // regardless of attached-client geometry. tmux's auto modes
            // (`latest`/`largest`/etc.) don't fire reliably on every tmux build
            // when a single client connects, which left the window pegged at
            // 80×24 while the terminal grew — tmux then filled
            // the difference with its hatched "viewport > pane" pattern. Manual
            // mode plus explicit `tmux resize-window` from the resize command
            // makes our intent the source of truth.
            "set-option",
            "-t",
            id,
            "window-size",
            "manual",
            ";",
            // Hide the status bar on this specific session.
            // `apply_server_options` sets `-g status off`, but that only
            // sticks if the tmux server is alive when it runs — on a clean
            // launch the server may start just to answer the `-g` set and then
            // exit (no sessions yet), discarding the global value. Setting it
            // session-local here is race-free.
            "set-option",
            "-t",
            id,
            "status",
            "off",
        ]);
        Ok(())
    }

    /// Resize the tmux window to `cols`×`rows`. Required because we run with
    /// `window-size manual` per session — without an explicit
    /// `resize-window`, tmux pins the window at its creation size even as
    /// the attached client's viewport changes, leaving the harness rendered
    /// into a corner of the pane with hatched padding around it.
    pub fn resize(&self, id: &str, cols: u32, rows: u32) -> Result<(), TmuxError> {
        let out = self
            .cmd()
            .args([
                "resize-window",
                "-t",
                id,
                "-x",
                &cols.to_string(),
                "-y",
                &rows.to_string(),
            ])
            .output_within(self.timeouts.call)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(())
    }

    /// Replace the pane's process with `command`, killing whatever is running.
    /// Used after the PTY bridge attaches so the harness boots into a viewport
    /// the attached client is already rendering.
    pub fn respawn_with(&self, id: &str, command: &str) -> Result<(), TmuxError> {
        self.respawn_with_cwd(id, command, None)
    }

    /// Like [`Self::respawn_with`], but pins the new process to a start
    /// directory with tmux's `respawn-pane -c`. Respawns the session's lead
    /// pane ([`Self::lead_pane`]), never a helper pane that is active.
    pub fn respawn_with_cwd(
        &self,
        id: &str,
        command: &str,
        cwd: Option<&str>,
    ) -> Result<(), TmuxError> {
        let target = self.lead_target(id)?;
        let id = target.as_str();
        let mut cmd = self.cmd();
        cmd.args(["respawn-pane", "-k"]);
        if let Some(cwd) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
            cmd.args(["-c", cwd]);
        }
        cmd.args(["-t", id, command]);
        let out = cmd.output_within(self.timeouts.call)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(())
    }

    /// Reuse a managed runner only if the previous script still owns the
    /// pane. Tmux evaluates the guard and enqueues the respawn together.
    pub fn respawn_managed_script(
        &self,
        id: &str,
        previous_dir: &str,
        script: &std::path::Path,
    ) -> Result<bool, TmuxError> {
        let safe = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.');
        let script = script.to_string_lossy();
        if id.is_empty()
            || !id.bytes().all(safe)
            || !previous_dir.starts_with("raum-cmd-")
            || !previous_dir.bytes().all(safe)
            || !script.starts_with("/tmp/raum-cmd-")
            || !script.bytes().all(|b| b == b'/' || safe(b))
        {
            return Err(TmuxError::NonZero {
                status: 1,
                stderr: "invalid managed runner path or pane".into(),
            });
        }
        // The lead pane is a tmux-made `%N`, safe on this command line.
        let target = self.lead_target(id)?;
        let id = target.as_str();
        let guard = format!(
            "#{{&&:#{{==:#{{pane_dead}},0}},#{{m:*/{previous_dir}/runner*,#{{pane_start_command}}}}}}"
        );
        let launch = format!(
            "respawn-pane -k -t {id} \"exec /bin/sh '{script}'\"; display-message -p started"
        );
        let out = self
            .cmd()
            .args([
                "if-shell",
                "-F",
                "-t",
                id,
                &guard,
                &launch,
                "display-message -p unavailable",
            ])
            .output_within(self.timeouts.call)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        match decode_lossy(out.stdout).trim() {
            "started" => Ok(true),
            "unavailable" => Ok(false),
            output => Err(TmuxError::NonZero {
                status: 1,
                stderr: format!("unexpected managed runner response: {output}"),
            }),
        }
    }

    /// Set the pane's retained history (`TMUX_HISTORY_LIMIT`: how deep a
    /// native terminal can load back). This is called for both newly-created
    /// sessions and already-existing sessions during reattach so old panes
    /// stop clipping future Codex resume output at a previous smaller limit.
    pub fn set_history_limit(&self, id: &str, limit: u32) {
        let limit = limit.to_string();
        self.run_quiet(&["set-option", "-w", "-t", id, "history-limit", &limit]);
    }

    pub fn kill_session(&self, id: &str) -> Result<(), TmuxError> {
        let out = self
            .cmd()
            .args(["kill-session", "-t", id])
            .output_within(self.timeouts.call)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(())
    }

    /// Check whether the pane's process has exited. Returns `Ok(Some(exit_code))`
    /// when the pane is dead, `Ok(None)` when it is still running, or `Err` if the
    /// session no longer exists (killed externally).
    ///
    /// Requires `remain-on-exit on` (set by [`Self::new_session`]) so that tmux
    /// keeps the dead pane alive long enough for us to read `pane_dead_status`.
    ///
    /// Answers for the session's lead pane ([`Self::lead_pane`]), never a
    /// helper pane a tool split into raum's window.
    pub fn check_pane_dead(&self, id: &str) -> Result<Option<i32>, TmuxError> {
        let row = self
            .lead_pane_row(id, "#{pane_dead}:#{pane_dead_status}")?
            .map(|(_, row)| row)
            .unwrap_or_default();
        parse_pane_dead_probe(&row).map_err(|()| TmuxError::NonZero {
            status: 1,
            stderr: format!("can't find session: {id}"),
        })
    }

    /// Whether the lead pane of `id` is dead and what it was last started
    /// with, in one call. Tells a harness launch that landed (alive, not
    /// [`PLACEHOLDER_COMMAND`]) from one that did not, after tmux failed to
    /// confirm it.
    pub fn pane_launch(&self, id: &str) -> Result<PaneLaunch, TmuxError> {
        let line = self
            .lead_pane_row(id, "#{pane_dead}\t#{pane_start_command}")?
            .map(|(_, row)| row)
            .unwrap_or_default();
        match line.split_once('\t') {
            Some((dead @ ("0" | "1"), start_command)) => Ok(PaneLaunch {
                dead: dead == "1",
                start_command: start_command.to_string(),
            }),
            _ => Err(TmuxError::NonZero {
                status: 1,
                stderr: format!("can't find session: {id}"),
            }),
        }
    }

    /// [`Self::check_pane_dead`] for every session on the socket in one
    /// `list-panes -a` fork: `session name -> Some(exit_code)` when dead,
    /// `None` when running; a session missing from the map is not on the
    /// server. Uncached — the listing is as fresh as a per-session probe, so
    /// callers that act on the answer immediately (the boot rehydrate) may use
    /// it in place of N `check_pane_dead` forks.
    pub fn check_panes_dead_all(&self) -> Result<HashMap<String, Option<i32>>, TmuxError> {
        self.list_panes_all(DEAD_POLL_FORMAT)
            .map(|listing| parse_panes_dead(&listing))
    }

    /// [`Self::check_pane_dead`] for the 300 ms pane-death poll: answers from a
    /// single `list-panes -a` covering every pane on the socket, cached for
    /// [`DEAD_POLL_CACHE_TTL`]. The per-session `display-message` cost one tmux
    /// fork per live pane per tick; this is one fork per tick for all of them.
    ///
    /// Semantics match `check_pane_dead` exactly — `Ok(Some(code))` dead,
    /// `Ok(None)` alive, `Err` when the session is not on the server (killed
    /// externally, or the server itself is gone). Only for the polling monitor:
    /// callers that act on the answer immediately (respawn) must use
    /// `check_pane_dead` or the uncached [`Self::check_panes_dead_all`] so they
    /// never read a stale tick.
    pub fn check_pane_dead_polled(&self, id: &str) -> Result<Option<i32>, TmuxError> {
        let not_listed = || TmuxError::NonZero {
            status: 1,
            stderr: format!("can't find pane: {id}"),
        };
        let cache = &*self.dead_cache;
        let mut poll = cache.poll.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some((at, panes)) = &poll.listing
                && at.elapsed() < DEAD_POLL_CACHE_TTL
            {
                return panes.get(id).copied().ok_or_else(not_listed);
            }
            if let Some((at, command, after)) = &poll.timed_out
                && at.elapsed() < DEAD_POLL_TIMEOUT_BACKOFF
            {
                return Err(TmuxError::Timeout {
                    command: command.clone(),
                    after: *after,
                });
            }
            if !poll.in_flight {
                break;
            }
            // Another monitor is listing: wait for its answer instead of
            // asking tmux again — at most one listing's budget, so N monitors
            // cost one budget, not N in a row.
            let wait = self.timeouts.call + Duration::from_secs(1);
            let (next, waited) = cache
                .done
                .wait_timeout_while(poll, wait, |p| p.in_flight)
                .unwrap_or_else(PoisonError::into_inner);
            poll = next;
            if waited.timed_out() {
                return Err(TmuxError::Timeout {
                    command: "list-panes (waiting for another poll)".to_string(),
                    after: wait,
                });
            }
        }
        poll.in_flight = true;
        drop(poll);
        let listed = self.list_panes_all(DEAD_POLL_FORMAT);
        let mut poll = cache.poll.lock().unwrap_or_else(PoisonError::into_inner);
        poll.in_flight = false;
        cache.done.notify_all();
        match listed {
            // A dead server lists no panes (Ok, empty) and every id below reads
            // as gone — same as the per-session probe.
            Ok(listing) => {
                let panes = parse_panes_dead(&listing);
                let answer = panes.get(id).copied().ok_or_else(not_listed);
                poll.listing = Some((Instant::now(), panes));
                poll.timed_out = None;
                answer
            }
            // tmux did not answer: remember it for a moment, so the other
            // monitors do not each wait out the same budget.
            Err(TmuxError::Timeout { command, after }) => {
                poll.timed_out = Some((Instant::now(), command.clone(), after));
                Err(TmuxError::Timeout { command, after })
            }
            // A *failed* listing is a different thing and must never be
            // cached: the map is shared by every monitor, so one transient
            // fork failure would report every pane gone at once and each
            // monitor would exit for good. Fall back to the per-session probe
            // for this tick and leave the cache alone.
            Err(_) => {
                drop(poll);
                self.check_pane_dead(id)
            }
        }
    }

    /// The session's lead pane (`%N`): the pane it was created with, which
    /// is the lowest `#{pane_id}` across its windows (tmux numbers panes in
    /// creation order and `respawn-pane` keeps the id). raum's sessions hold
    /// one pane, but a tool that runs `tmux split-window` in raum's window
    /// (Claude Code's tmux teammate mode, see `ControlEvent::ForeignSplit`)
    /// adds helper panes and may make one of them active. Whatever answers
    /// for the session — its death, its launch, its context, its seed, its
    /// stream — must follow the lead pane, not the active one, or a helper
    /// that exits reads as the session dying and its output streams as the
    /// session's.
    ///
    /// `Ok(None)` when tmux cannot find the session. A pane id passed in is
    /// its own lead.
    pub fn lead_pane(&self, session: &str) -> Result<Option<String>, TmuxError> {
        Ok(self.lead_pane_row(session, "")?.map(|(pane, _)| pane))
    }

    /// Session name -> lead pane id (`%N`, see [`Self::lead_pane`]) for
    /// every session on the server, in one `list-panes -a`. A cold server
    /// is an empty map, as [`Self::list_sessions`] answers.
    pub fn lead_panes(&self) -> Result<HashMap<String, String>, TmuxError> {
        let listing = self.list_panes_all("#{session_name}\t#{pane_id}")?;
        Ok(listing
            .lines()
            .filter_map(|line| {
                let (name, pane) = line.trim_end_matches('\r').split_once(SEP)?;
                let (name, pane) = (name.trim(), pane.trim());
                (!name.is_empty() && is_pane_id(pane)).then(|| (name.to_string(), pane.to_string()))
            })
            .collect())
    }

    /// [`Self::lead_pane`], or `id` itself when tmux cannot find it (the
    /// command that follows then reports the missing target as before).
    fn lead_target(&self, id: &str) -> Result<String, TmuxError> {
        Ok(self.lead_pane(id)?.unwrap_or_else(|| id.to_string()))
    }

    /// `format` for the lead pane of `session` ([`Self::lead_pane`]), in
    /// one call: `(pane id, row)`. `Ok(None)` when tmux cannot find the
    /// session; a cold server is the `NonZero` tmux answers with.
    fn lead_pane_row(
        &self,
        session: &str,
        format: &str,
    ) -> Result<Option<(String, String)>, TmuxError> {
        let format = if format.is_empty() {
            "#{pane_id}".to_string()
        } else {
            format!("#{{pane_id}}{SEP}{format}")
        };
        let mut cmd = self.cmd();
        if is_pane_id(session) {
            cmd.args(["display-message", "-p", "-t", session, &format]);
        } else {
            cmd.args(["list-panes", "-s", "-t", session, "-F", &format]);
        }
        let out = cmd.output_within(self.timeouts.call)?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.contains("can't find") {
                return Ok(None);
            }
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: stderr.into_owned(),
            });
        }
        let listing = decode_lossy(out.stdout);
        Ok(lead_row(&listing).map(|(pane, row)| (pane.to_string(), row.to_string())))
    }

    /// `tmux list-panes -a -F <format>` — one line per session on the whole
    /// server. A cold socket yields an empty listing rather than an error,
    /// matching [`Self::list_sessions`].
    ///
    /// Rows are narrowed to each session's lead pane ([`Self::lead_pane`]).
    /// Callers key the rows by `#{session_name}`, and raum's own sessions
    /// hold one pane — but a tool that runs `tmux split-window` inside
    /// raum's window adds panes we must not confuse with the lead one.
    /// Unnarrowed, a foreign pane's row would overwrite the lead pane's, and
    /// a helper that exits would read as the session itself dying.
    ///
    /// The session and pane id are prepended to the caller's format and
    /// matched here rather than with `list-panes -f`, so the narrowing
    /// depends on nothing but the format fields themselves. Rows are
    /// separated by [`SEP`].
    fn list_panes_all(&self, format: &str) -> Result<String, TmuxError> {
        let with_lead = format!("#{{session_name}}\t#{{pane_id}}\t{format}");
        let out = self
            .cmd()
            .args(["list-panes", "-a", "-F", &with_lead])
            .output_within(self.timeouts.call)?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if is_no_server_stderr(&stderr) {
                return Ok(String::new());
            }
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: stderr.into_owned(),
            });
        }
        Ok(lead_rows_per_session(&String::from_utf8_lossy(&out.stdout)))
    }

    /// Replayable (`-e -J`) capture of the `lines` history rows above the
    /// visible screen plus the screen itself, LF-separated. `None` while the
    /// pane is in alternate-screen (its normal history sits behind the TUI).
    /// Feeds the web's text features (`terminal_capture_history`): tmux
    /// keeps the lossless `history-limit`.
    pub fn capture_pane_history(&self, id: &str, lines: u32) -> Result<Option<Vec<u8>>, TmuxError> {
        let start = format!("-{lines}");
        let (alternate_on, capture) =
            self.alternate_and_capture(id, &start, self.timeouts.capture_for(Some(lines)))?;
        Ok((!alternate_on).then_some(capture))
    }

    /// Plain-text capture of the pane ([`PaneTextTail`]): the newest
    /// `history_lines` history rows above the screen (`capture-pane -S -N`)
    /// and the screen; `None` captures the whole history.
    ///
    /// The capture of the active screen (`normal`, or `alternate` while a
    /// full-screen program runs) is what the bound applies to; the normal
    /// screen saved under an alternate screen is never more than a screen.
    /// The `*_first_row` fields say where each capture starts in the pane's
    /// whole history, so a line's row is the same bounded or not.
    pub fn capture_pane_text_tail(
        &self,
        id: &str,
        history_lines: Option<u32>,
    ) -> Result<PaneTextTail, TmuxError> {
        let start = history_lines.map_or_else(|| "-".to_string(), |n| format!("-{n}"));
        let out = self
            .cmd()
            .args([
                "display-message",
                "-p",
                "-t",
                id,
                "#{alternate_on}\t#{history_size}",
                ";",
                "capture-pane",
                "-p",
                "-S",
                &start,
                "-E",
                "-",
                "-t",
                id,
            ])
            .output_within(self.timeouts.capture_for(history_lines))?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        let split = out.stdout.iter().position(|&b| b == b'\n');
        let head =
            String::from_utf8_lossy(&out.stdout[..split.unwrap_or(out.stdout.len())]).into_owned();
        let mut fields = head.split(SEP);
        let alternate_on = fields.next().is_some_and(|f| f.trim() == "1");
        let history_size: u32 = fields
            .next()
            .and_then(|f| f.trim().parse().ok())
            .unwrap_or(0);
        let mut capture = out.stdout;
        capture.drain(..split.map_or(capture.len(), |i| i + 1));
        // History rows above the capture that the bound left out.
        let skipped = history_lines.map_or(0, |n| history_size.saturating_sub(n)) as usize;
        if alternate_on {
            return Ok(PaneTextTail {
                normal: self.capture_pane_alt_plain(id)?,
                alternate: Some(decode_lossy(capture)),
                normal_first_row: 0,
                alternate_first_row: skipped,
            });
        }
        Ok(PaneTextTail {
            normal: decode_lossy(capture),
            alternate: None,
            normal_first_row: skipped,
            alternate_first_row: 0,
        })
    }

    /// The window title and visible text of every pane in `ids`, in ONE
    /// tmux invocation — the input to screen-state reading
    /// (`raum_core::harness::screen`). Plain text, no escapes, visible rows
    /// only: what a person looking at the pane sees right now, alternate
    /// screen or not.
    ///
    /// Each session is read at its lead pane ([`Self::lead_pane`]), never a
    /// helper pane a tool split into its window and made active: one
    /// `list-panes -a` ([`Self::lead_panes`]) resolves every lead first.
    /// The result stays keyed by session id.
    ///
    /// A session that no longer exists is absent from the result (the
    /// caller treats a missing id as "no reading this round"); one that
    /// vanishes between the two calls also drops the sessions listed after
    /// it (tmux stops the sequence at the failed capture).
    pub fn capture_screens(&self, ids: &[&str]) -> Result<HashMap<String, PaneScreen>, TmuxError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let leads = self.lead_panes()?;
        // Not listed: not on the server. Leaving it out keeps it from
        // cutting the sequence short for the sessions after it.
        let targets: Vec<(usize, &str)> = ids
            .iter()
            .enumerate()
            .filter_map(|(i, id)| leads.get(*id).map(|pane| (i, pane.as_str())))
            .collect();
        if targets.is_empty() {
            return Ok(HashMap::new());
        }
        // A per-call marker no pane can be showing, so a pane that happens
        // to display an older marker (a log, this source file) cannot be
        // mistaken for a record boundary.
        let marker = format!(
            "@@raum-screen-{}-{}@@",
            std::process::id(),
            SCREEN_CAPTURE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let mut cmd = self.cmd();
        for (n, (i, pane)) in targets.iter().enumerate() {
            if n > 0 {
                cmd.arg(";");
            }
            // `#{session_name}` is still checked against the id asked for
            // (`parse_screens`), so a pane id that moved to another session
            // in between cannot answer for this one.
            cmd.args(["display-message", "-p", "-t", pane])
                .arg(format!("{marker}\t{i}\t#{{session_name}}\t#{{pane_title}}"))
                .args([";", "capture-pane", "-p", "-t", pane]);
        }
        let out = cmd.output_within(self.timeouts.capture)?;
        if out.stdout.is_empty() && !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(parse_screens(&decode_lossy(out.stdout), &marker, ids))
    }

    /// Plain text of exactly what the pane shows right now — the visible
    /// screen of whichever buffer is active (the alternate screen for a
    /// full-screen TUI), no scrollback, no escapes.
    ///
    /// Used where the question is "what is on screen at this moment", e.g.
    /// deciding whether a harness is showing a dialog. Scrollback would let
    /// text that scrolled away long ago answer that question.
    pub fn capture_visible_text(&self, id: &str) -> Result<String, TmuxError> {
        let out = self
            .cmd()
            .args(["capture-pane", "-p", "-t", id])
            .output_within(self.timeouts.call)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(decode_lossy(out.stdout))
    }

    /// Read the live screen, cursor, and paste mode in one tmux queue.
    pub fn capture_prompt(&self, id: &str) -> Result<PanePrompt, TmuxError> {
        let out = self
            .cmd()
            .args([
                "display-message",
                "-p",
                "-t",
                id,
                "#{cursor_x} #{cursor_y} #{pane_width} #{bracket_paste_flag} #{pane_dead}",
                ";",
                "capture-pane",
                "-p",
                "-t",
                id,
            ])
            .output_within(self.timeouts.call)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        let text = decode_lossy(out.stdout);
        let invalid = || TmuxError::NonZero {
            status: 1,
            stderr: "invalid prompt capture".into(),
        };
        let (header, screen) = text.split_once('\n').ok_or_else(invalid)?;
        let fields: Vec<_> = header
            .split_whitespace()
            .map(str::parse::<usize>)
            .collect::<Result<_, _>>()
            .map_err(|_| invalid())?;
        let [x, y, width, paste, dead] = fields.as_slice() else {
            return Err(invalid());
        };
        Ok(PanePrompt {
            x: *x,
            y: *y,
            width: *width,
            bracketed_paste: *paste == 1,
            dead: *dead == 1,
            screen: screen.to_string(),
        })
    }

    /// Press a named tmux key. Used to check whether a composer can move its
    /// caret onto an existing draft before writing anything into it.
    pub fn send_key(&self, id: &str, key: &str) -> Result<(), TmuxError> {
        let out = self
            .cmd()
            .args(["send-keys", "-t", id, "--", key])
            .output_within(self.timeouts.call)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(())
    }

    /// Type `text` into the pane as keystrokes, literally (`send-keys -l`):
    /// no word is read as a tmux key name, and no Enter follows. Unlike a
    /// paste, the app sees ordinary key events — what a TUI that binds a key
    /// (OpenCode's `!` for shell mode) needs.
    pub fn send_literal(&self, id: &str, text: &str) -> Result<(), TmuxError> {
        if text.is_empty() {
            return Ok(());
        }
        let out = self
            .cmd()
            .args(["send-keys", "-t", id, "-l", "--"])
            .args(literal_key_args(text))
            .output_within(self.timeouts.call)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(())
    }

    /// Press Backspace `count` times in the pane.
    pub fn send_backspaces(&self, id: &str, count: usize) -> Result<(), TmuxError> {
        if count == 0 {
            return Ok(());
        }
        let out = self
            .cmd()
            .args(["send-keys", "-t", id, "-N", &count.to_string(), "BSpace"])
            .output_within(self.timeouts.call)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(())
    }

    /// Return pane metadata used by the frontend tab strip in one
    /// `display-message` call.
    ///
    /// Output is
    /// `#{pane_current_command}<US>#{pane_current_path}<US>#{pane_title}<US>#{window_name}`.
    /// Any field may be empty when tmux hasn't resolved it yet — callers treat
    /// empty as "no useful label". Unit Separator is used as the delimiter so
    /// ordinary spaces in titles and paths do not need escaping.
    /// Reports the session's lead pane ([`Self::lead_pane`]).
    pub fn pane_context(&self, id: &str) -> Result<PaneContext, TmuxError> {
        let Some((_, row)) = self.lead_pane_row(
            id,
            "#{pane_current_command}\t#{pane_current_path}\t#{pane_title}\t#{window_name}",
        )?
        else {
            return Err(TmuxError::NonZero {
                status: 1,
                stderr: format!("can't find session: {id}"),
            });
        };
        Ok(parse_pane_context(&row))
    }

    /// [`Self::pane_context`] for every pane on the socket in ONE invocation,
    /// keyed by session name. The tab strip refreshes context for all panes at
    /// once, which as per-session `display-message` calls cost one tmux fork
    /// per pane per refresh.
    ///
    /// [`Self::list_panes_all`] narrows each session to its lead pane, the
    /// one [`Self::pane_context`] reports, so the session name is a unique
    /// key even when a harness split the window.
    pub fn pane_context_all(&self) -> Result<HashMap<String, PaneContext>, TmuxError> {
        let listing = self.list_panes_all(
            "#{session_name}\t#{pane_current_command}\t#{pane_current_path}\t#{pane_title}\t#{window_name}",
        )?;
        let mut out = HashMap::new();
        for raw in listing.lines() {
            let line = raw.trim_end_matches('\r');
            let Some((name, rest)) = line.split_once(SEP) else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            out.insert(name.to_string(), parse_pane_context(rest));
        }
        Ok(out)
    }

    /// Whether the pane currently has the alternate screen buffer active
    /// (TUIs like `vim`, `htop`, Codex). Callers need this to choose between
    /// full-history capture (alt-screen apps cleanly separate the alt frame
    /// from the underlying normal scrollback) and viewport-only capture
    /// (non-alt TUIs corrupt scrollback with in-place redraws).
    pub fn is_alternate_on(&self, id: &str) -> Result<bool, TmuxError> {
        let out = self
            .cmd()
            .args(["display-message", "-p", "-t", id, "#{alternate_on}"])
            .output_within(self.timeouts.call)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim() == "1")
    }

    /// Answer `#{alternate_on}` AND capture the visible surface from `start` to
    /// the end of the pane (`capture-pane -e -J`, replayable), in ONE tmux
    /// invocation: two spawns would cost two process launches plus two
    /// socket handshakes. Returns the capture bytes verbatim; CRLF
    /// rewriting is the caller's.
    fn alternate_and_capture(
        &self,
        id: &str,
        start: &str,
        budget: Duration,
    ) -> Result<(bool, Vec<u8>), TmuxError> {
        let out = self
            .cmd()
            .args([
                "display-message",
                "-p",
                "-t",
                id,
                "#{alternate_on}",
                ";",
                "capture-pane",
                "-p",
                "-e",
                "-J",
                "-S",
                start,
                "-E",
                "-",
                "-t",
                id,
            ])
            .output_within(budget)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        // `display-message -p` emits exactly one line, so the first newline
        // separates the flag from the capture that follows it.
        let split = out.stdout.iter().position(|&b| b == b'\n');
        let alternate_on = out.stdout[..split.unwrap_or(out.stdout.len())].trim_ascii() == b"1";
        let mut capture = out.stdout;
        capture.drain(..split.map_or(capture.len(), |i| i + 1));
        Ok((alternate_on, capture))
    }

    /// `capture-pane -a` as plain text for the search index: the
    /// normal-buffer history preserved underneath a live alternate screen.
    /// Only meaningful while `#{alternate_on}` is 1 — tmux answers `no
    /// alternate screen` otherwise.
    fn capture_pane_alt_plain(&self, id: &str) -> Result<String, TmuxError> {
        let out = self
            .cmd()
            .args(["capture-pane", "-p", "-a", "-S", "-", "-E", "-", "-t", id])
            .output_within(self.timeouts.deep_capture)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(decode_lossy(out.stdout))
    }

    /// Type `command` into the session's shell and hit Enter. Used to launch
    /// an agent harness like `claude` / `codex` / `opencode` without going
    /// through `respawn-pane` (e.g. plain Shell sessions where the user's
    /// login shell is the right entry point).
    pub fn send_command(&self, id: &str, command: &str) -> Result<(), TmuxError> {
        let mut cmd = self.cmd();
        cmd.args(["send-keys", "-t", id]);
        if !command.is_empty() {
            cmd.arg(command);
        }
        cmd.arg("Enter");
        let out = cmd.output_within(self.timeouts.call)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(())
    }

    /// Paste `payload` into the pane as if the user had pressed <kbd>Paste</kbd>
    /// in the host terminal. Implemented via `tmux load-buffer` +
    /// `tmux paste-buffer`, which is the only route that lets tmux wrap the
    /// bytes in bracketed-paste CSIs (`ESC[200~ … ESC[201~`) *conditionally*
    /// on the foreground app having enabled DECSET 2004. Harnesses like Claude
    /// Code / Codex / OpenCode use that wrap to recognise the payload as an
    /// attachment drop rather than a run of keystrokes; shells and `vim`
    /// insert-mode see the right thing too.
    ///
    /// When `bracketed` is true we pass `-p` to `paste-buffer`; when false we
    /// omit it (the inner app will never see CSI 200/201 even if it would
    /// accept them). `-d` deletes the named buffer on the way out so rapid
    /// drops don't leak entries into the tmux buffer stack.
    ///
    /// The buffer name is caller-supplied so the test harness can prove the
    /// round-trip without clashing with parallel drops on the same socket.
    pub fn paste_into_pane(
        &self,
        target: &str,
        buffer_name: &str,
        payload: &[u8],
        bracketed: bool,
    ) -> Result<(), TmuxError> {
        // Stage 1 — load-buffer reads from stdin when the final positional
        // argument is `-`. We override the default `stdin(Null)` from
        // `cmd()` so the child can read `payload` verbatim, byte-for-byte;
        // this is how we dodge any shell-escaping of the file path itself.
        let mut load = self.cmd();
        load.args(["load-buffer", "-b", buffer_name, "-"]);
        let loaded = output_within(&mut load, self.timeouts.capture, Some(payload))?;
        if !loaded.status.success() {
            return Err(TmuxError::NonZero {
                status: loaded.status.code().unwrap_or(-1),
                stderr: "load-buffer failed".to_string(),
            });
        }

        // Stage 2 — paste-buffer into the target's lead pane (a helper pane
        // a tool split in and made active must not get the drop). `-d` frees
        // the buffer after use; `-p` requests bracketed-paste wrapping when
        // the pane's foreground app has DECSET 2004 enabled.
        let target = self.lead_target(target)?;
        let mut paste = self.cmd();
        paste.args(["paste-buffer", "-b", buffer_name, "-d"]);
        if bracketed {
            paste.arg("-p");
        }
        paste.args(["-t", &target]);
        let out = paste.output_within(self.timeouts.call)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(())
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(&self.binary);
        c.arg("-L").arg(&self.socket);
        c.stdin(Stdio::null());
        // The client that starts the server hands it its working directory
        // for good. Once that directory is deleted (raum started from a
        // worktree that was later removed), tmux starts every new pane in
        // the dead directory whatever `-c` says, and a harness there exits
        // at once ("No such file or directory").
        c.current_dir(SERVER_DIR);
        c
    }
}

// ---------------------------------------------------------------------------
// Seeding a terminal from tmux (the native grid's history, `native_term.rs`)
// ---------------------------------------------------------------------------

/// Where to seed a session from: its pane, whether that pane is on the
/// alternate screen, its size, and the control-mode clients attached to the
/// session (the bridges streaming it). See [`TmuxManager::seed_target`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeedTarget {
    /// `%N` — the session's pane.
    pub pane_id: String,
    pub alternate_on: bool,
    pub width: u32,
    pub height: u32,
    /// `client-<pid>` names of the control-mode clients on the session.
    pub control_clients: Vec<String>,
    /// Rows of history above the screen. It cannot grow while the pane is
    /// on the alternate screen (tmux stops collecting history there).
    pub history_size: u32,
}

/// The terminal state of a pane that a byte stream alone does not carry:
/// cursor, DECSET-style modes, scroll region and size. Field set mirrors the
/// control transport's attach-time metadata, plus bracketed paste and the
/// scroll region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneModes {
    pub alternate_on: bool,
    pub cursor_x: u32,
    pub cursor_y: u32,
    pub cursor_visible: bool,
    pub keypad_cursor: bool,
    pub keypad_app: bool,
    pub wrap: bool,
    pub origin: bool,
    pub insert: bool,
    pub mouse_standard: bool,
    pub mouse_button: bool,
    pub mouse_any: bool,
    pub mouse_sgr: bool,
    pub mouse_utf8: bool,
    pub bracketed_paste: bool,
    pub scroll_upper: u32,
    pub scroll_lower: u32,
    pub width: u32,
    pub height: u32,
    /// While on the alternate screen: where the normal screen's cursor was
    /// when the program switched (`?1049h` saves it; leaving with `?1049l`
    /// restores it). `None` when tmux saved none (`?47h` / `?1047h`).
    pub alternate_saved_cursor: Option<(u32, u32)>,
    /// Rows of history above the screen when the modes were read; in a seed's
    /// command list, at the cut (the native grid's history on demand counts
    /// from it).
    pub history_size: u32,
}

impl Default for PaneModes {
    /// A terminal's power-on state: autowrap on, cursor visible.
    fn default() -> Self {
        Self {
            alternate_on: false,
            cursor_x: 0,
            cursor_y: 0,
            cursor_visible: true,
            keypad_cursor: false,
            keypad_app: false,
            wrap: true,
            origin: false,
            insert: false,
            mouse_standard: false,
            mouse_button: false,
            mouse_any: false,
            mouse_sgr: false,
            mouse_utf8: false,
            bracketed_paste: false,
            scroll_upper: 0,
            scroll_lower: 0,
            width: 0,
            height: 0,
            alternate_saved_cursor: None,
            history_size: 0,
        }
    }
}

/// Field order matches [`parse_pane_modes`]. Passed as one argv element, so
/// neither the tabs nor the `#` need quoting.
const PANE_MODES_FORMAT: &str = "#{alternate_on}\t#{cursor_x}\t#{cursor_y}\t#{cursor_flag}\t\
#{keypad_cursor_flag}\t#{keypad_flag}\t#{wrap_flag}\t#{origin_flag}\t#{insert_flag}\t\
#{mouse_standard_flag}\t#{mouse_button_flag}\t#{mouse_any_flag}\t#{mouse_sgr_flag}\t\
#{mouse_utf8_flag}\t#{bracket_paste_flag}\t#{scroll_region_upper}\t#{scroll_region_lower}\t\
#{pane_width}\t#{pane_height}\t#{alternate_saved_x}\t#{alternate_saved_y}\t#{history_size}";

/// Parse a [`PANE_MODES_FORMAT`] line. A field an older tmux does not know
/// expands to nothing; it keeps its [`PaneModes::default`] value.
#[must_use]
pub fn parse_pane_modes(line: &str) -> PaneModes {
    let mut out = PaneModes::default();
    let fields: Vec<&str> = line.trim_end_matches(['\r', '\n']).split(SEP).collect();
    let num = |i: usize| fields.get(i).and_then(|f| f.trim().parse::<u32>().ok());
    let flag = |i: usize, default: bool| num(i).map_or(default, |n| n == 1);
    out.alternate_on = flag(0, false);
    out.cursor_x = num(1).unwrap_or(0);
    out.cursor_y = num(2).unwrap_or(0);
    out.cursor_visible = flag(3, true);
    out.keypad_cursor = flag(4, false);
    out.keypad_app = flag(5, false);
    out.wrap = flag(6, true);
    out.origin = flag(7, false);
    out.insert = flag(8, false);
    out.mouse_standard = flag(9, false);
    out.mouse_button = flag(10, false);
    out.mouse_any = flag(11, false);
    out.mouse_sgr = flag(12, false);
    out.mouse_utf8 = flag(13, false);
    out.bracketed_paste = flag(14, false);
    out.scroll_upper = num(15).unwrap_or(0);
    out.scroll_lower = num(16).unwrap_or(0);
    out.width = num(17).unwrap_or(0);
    out.height = num(18).unwrap_or(0);
    // tmux reports an unsaved cursor as UINT_MAX.
    out.alternate_saved_cursor = num(19)
        .zip(num(20))
        .filter(|&(x, y)| x != u32::MAX && y != u32::MAX);
    out.history_size = num(21).unwrap_or(0);
    out
}

/// Live snapshot for checking whether the agent's composer can receive input.
#[derive(Debug, PartialEq, Eq)]
pub struct PanePrompt {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub bracketed_paste: bool,
    pub dead: bool,
    pub screen: String,
}

/// A pane captured for seeding: its modes and an escape-preserving
/// (`-e -J`) capture of up to the requested history plus the whole screen,
/// as tmux printed it (one LF-terminated line per logical row).
#[derive(Debug, Clone, Default)]
pub struct PaneSeed {
    pub modes: PaneModes,
    /// The normal buffer: history and normal screen. On the alternate screen
    /// ([`TmuxManager::capture_seed_alternate`]) the normal screen is the one
    /// tmux saved under the program's frame.
    pub content: Vec<u8>,
    /// The alternate screen's visible frame, from
    /// [`TmuxManager::capture_seed_alternate`]. `None` from
    /// [`TmuxManager::capture_seed`].
    pub alternate: Option<Vec<u8>>,
    /// Bytes tmux has read from the program but not yet applied to the
    /// screen: the start of an escape sequence that has not ended
    /// (`capture-pane -P`), decoded from tmux's `-C` octal form. Taken in
    /// the same command list as the captures, so it is the rest of the
    /// stream up to the cut: write it after the screen, before live output.
    /// Empty when nothing is pending.
    pub pending: Vec<u8>,
}

/// Separates the captures of [`TmuxManager::capture_seed_alternate`]'s one
/// command list. Per call, so no pane can be showing it.
static SEED_CAPTURE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// History rows one `capture-pane` of a seed's command list takes at most
/// (the native grid's history on demand seeds up to 100 000 rows).
///
/// tmux builds a capture's whole output in one buffer, and its allocator
/// keeps the high-water mark: a tmux server holding 95 000 rows of a
/// 120-column pane grew from 84 to 183 MiB over seven deep captures and
/// kept growing. The same captures as 10 000-row chunks in the same command
/// list kept it at 101 MiB and took as long. Being one command list, the
/// chunks are one exact cut. See [`SeedCaptures::join`] for the seams.
const SEED_CAPTURE_CHUNK: u32 = 10_000;

/// How [`push_seed_captures`] laid out a seed's history capture.
struct SeedCaptures {
    /// Number of chunks. With more than one, every probe and chunk output
    /// follows a [`Self::marker`] line.
    chunks: usize,
    /// The row offset the first chunk ends at, with more than one chunk:
    /// tmux's history at the cut must reach it, or that chunk repeated the
    /// oldest row (see [`push_seed_captures`]).
    needed: Option<u32>,
    marker: String,
}

/// Append to `cmd`, each after a `;`, the commands that capture history
/// rows `-rows ..= -1` and, with `with_screen`, every screen row after them
/// (`capture-pane -p -e -J`): at most `chunk` history rows per capture.
///
/// tmux clamps a start above the pane's oldest row to that row, so a window
/// deeper than the history is all of it — but a chunk wholly above the
/// oldest row would be clamped to it and print it again. Chunks whose last
/// row is not in the `history_size` rows the lookup saw are left out, and
/// the first one kept starts at `-rows` (clamped by tmux at the cut), so
/// rows that scrolled in after the lookup are captured too.
///
/// Before the chunks, one probe per boundary: the boundary's two rows,
/// `-J` (one line when the upper row wraps into the lower, two otherwise).
fn push_seed_captures(
    cmd: &mut std::process::Command,
    pane_id: &str,
    rows: u32,
    history_size: u32,
    with_screen: bool,
    chunk: u32,
) -> SeedCaptures {
    let chunk = chunk.max(1);
    let mut from = rows;
    while from > chunk && from - chunk + 1 > history_size {
        from -= chunk;
    }
    let needed = (from > chunk).then(|| from - chunk + 1);
    let mut ranges = Vec::new();
    let mut boundaries = Vec::new();
    let mut top = rows;
    while from > chunk {
        let last = from - chunk + 1;
        ranges.push((format!("-{top}"), format!("-{last}")));
        boundaries.push(last);
        from -= chunk;
        top = from;
    }
    let end = if with_screen { "-" } else { "-1" };
    ranges.push((format!("-{top}"), end.to_string()));
    let marker = if ranges.len() > 1 {
        format!(
            "@@raum-chunk-{}-{}@@",
            std::process::id(),
            SEED_CAPTURE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )
    } else {
        String::new()
    };
    let marked = |cmd: &mut std::process::Command| {
        if !marker.is_empty() {
            cmd.args([";", "display-message", "-p", "-t", pane_id, &marker]);
        }
    };
    for last in &boundaries {
        marked(cmd);
        let (upper, lower) = (format!("-{last}"), format!("-{}", last - 1));
        cmd.args([";", "capture-pane", "-p", "-J", "-S", &upper, "-E", &lower]);
        cmd.args(["-t", pane_id]);
    }
    for (start, end) in &ranges {
        marked(cmd);
        cmd.args([
            ";",
            "capture-pane",
            "-p",
            "-e",
            "-J",
            "-S",
            start,
            "-E",
            end,
        ]);
        cmd.args(["-t", pane_id]);
    }
    SeedCaptures {
        chunks: ranges.len(),
        needed,
        marker,
    }
}

impl SeedCaptures {
    /// The history (and screen) rows from the output of the commands
    /// [`push_seed_captures`] appended, as one capture of them would print
    /// them. `None` when the output is not laid out as planned.
    ///
    /// Two seams need care:
    ///
    /// * A capture always ends in a line break, also when its last row wraps
    ///   into the next (tmux's `-p`), so a line a chunk boundary cuts would
    ///   come out as two lines — the same on screen at this width, but no
    ///   longer one line to copy or reflow. Where the boundary's probe shows
    ///   the wrap, that break is dropped and the line is whole again.
    /// * Each capture writes its escapes relative to the default state, so
    ///   a colour (or link) still on at the end of one chunk would run on
    ///   into the next. Each chunk but the last ends with an SGR reset and
    ///   a link close, the state the next one starts from.
    fn join(&self, out: &[u8]) -> Option<Vec<u8>> {
        if self.chunks <= 1 {
            return Some(out.to_vec());
        }
        let parts = split_at_marker_lines(out, &self.marker);
        // Nothing before the first marker, then the probes, then the chunks.
        if parts.len() != 2 * self.chunks || !parts[0].is_empty() {
            return None;
        }
        let probes = &parts[1..self.chunks];
        let chunks = &parts[self.chunks..];
        const SEAM: &[u8] = b"\x1b[0m\x1b]8;;\x1b\\";
        let mut joined = Vec::with_capacity(chunks.iter().map(|c| c.len() + SEAM.len() + 1).sum());
        for (i, chunk) in chunks.iter().enumerate() {
            let Some(probe) = probes.get(i) else {
                joined.extend_from_slice(chunk);
                break;
            };
            // Two rows: one line when the upper wraps into the lower.
            #[allow(clippy::naive_bytecount)]
            let wraps = probe.iter().filter(|&&b| b == b'\n').count() == 1;
            joined.extend_from_slice(chunk.strip_suffix(b"\n").unwrap_or(chunk));
            joined.extend_from_slice(SEAM);
            if !wraps {
                joined.push(b'\n');
            }
        }
        Some(joined)
    }
}

/// Rows of plain text compared at each seam of a two-phase capture
/// ([`TmuxManager::capture_seed_head`]).
const SEED_SEAM_ROWS: u32 = 16;

/// A `capture-pane -S`/`-E` value for absolute row `row`, counted from the
/// pane's oldest history row. tmux expands it when the command runs, so it
/// names the same row however much output arrived since the caller looked —
/// until tmux trims its history at the limit, which every seam check catches.
fn absolute_row(row: u32) -> String {
    format!("#{{e|-:{row},#{{history_size}}}}")
}

/// The plain rows a seam is checked on: the last [`SEED_SEAM_ROWS`] up to
/// absolute row `last`.
fn seam_rows(last: u32) -> (u32, u32) {
    (last.saturating_sub(SEED_SEAM_ROWS - 1), last)
}

/// A fresh marker line for one command list's outputs.
fn seed_marker() -> String {
    format!(
        "@@raum-seed-{}-{}@@",
        std::process::id(),
        SEED_CAPTURE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

/// Append the capture of `pane_id`'s pending bytes ([`PaneSeed::pending`])
/// to a seed's command list, behind a marker line of its own; returns the
/// marker for [`take_pending`]. Goes before the continue, so it is under the
/// same pause and the same cut as the screen capture.
fn push_pending_capture(cmd: &mut std::process::Command, pane_id: &str) -> String {
    let marker = seed_marker();
    cmd.args([";", "display-message", "-p", "-t", pane_id, &marker]);
    cmd.args([";", "capture-pane", "-p", "-P", "-C", "-t", pane_id]);
    marker
}

/// Cut the pending capture [`push_pending_capture`] appended off the end of
/// `out` and decode it; `out` is left as the command list printed it
/// without it. `None` when the marker line is missing.
fn take_pending(out: &mut Vec<u8>, marker: &str) -> Option<Vec<u8>> {
    let line = [marker.as_bytes(), b"\n"].concat();
    let at = out
        .windows(line.len())
        .enumerate()
        .rev()
        .find(|(i, w)| *w == line.as_slice() && (*i == 0 || out[i - 1] == b'\n'))
        .map(|(i, _)| i)?;
    let pending = decode_capture_octal(&out[at + line.len()..]);
    out.truncate(at);
    Some(pending)
}

/// tmux's `capture-pane -C` form back to bytes: the octal escapes of the
/// control protocol's `%output` ([`crate::control::unescape_into`]: `\ooo`
/// for bytes below 0x20, from 0x80 and `\` itself). The line break tmux
/// ends the capture with is not part of it.
fn decode_capture_octal(raw: &[u8]) -> Vec<u8> {
    let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
    let mut out = Vec::with_capacity(raw.len());
    crate::control::unescape_into(&mut out, raw);
    out
}

/// Append one captured chunk to `out` as [`SeedCaptures::join`] does: its
/// line break dropped when its last row wraps into the next chunk, then the
/// escape state reset the next chunk starts from.
fn push_chunk(out: &mut Vec<u8>, chunk: &[u8], wraps: bool) {
    const SEAM: &[u8] = b"\x1b[0m\x1b]8;;\x1b\\";
    out.extend_from_slice(chunk.strip_suffix(b"\n").unwrap_or(chunk));
    out.extend_from_slice(SEAM);
    if !wraps {
        out.push(b'\n');
    }
}

/// A two-row `-J` probe printed one line: its upper row wraps into the lower.
fn probe_wraps(probe: &[u8]) -> bool {
    #[allow(clippy::naive_bytecount)]
    let lines = probe.iter().filter(|&&b| b == b'\n').count();
    lines == 1
}

/// The rows of a deep window older than its newest part, captured before the
/// cut ([`TmuxManager::capture_seed_head`]) and completed under it
/// ([`TmuxManager::capture_seed_after`]).
#[derive(Debug, Clone, Default)]
pub struct SeedHead {
    /// Absolute rows `start .. end` (counted from the oldest history row) as
    /// `capture-pane -e -J` prints them, chunk seams joined, ready for the
    /// newest rows to follow.
    pub content: Vec<u8>,
    pub start: u32,
    pub end: u32,
    /// The plain rows the head ends with; the next call must find them again
    /// at the same absolute rows.
    seam: Vec<u8>,
    /// Every chunk's last rows (absolute last row, plain rows), which the
    /// cut re-reads to prove nothing moved ([`TmuxManager::capture_seed_after`]).
    seams: Vec<(u32, Vec<u8>)>,
    width: u32,
    /// tmux's history size at the head's last call.
    history_size: u32,
    /// The pane's history limit: a trim removes a tenth of it at once.
    history_limit: u32,
}

impl SeedHead {
    /// Rows one trim removes (tmux: a tenth of the limit, at least one), so
    /// the step by which a trim moves every absolute row.
    fn trim_step(&self) -> u32 {
        (self.history_limit / 10).max(1)
    }
}

/// Whether plain `rows` are one line repeated (blank rows, a progress line):
/// rows like that cannot show where they are.
fn repeats_one_line(rows: &[u8]) -> bool {
    let rows = rows.strip_suffix(b"\n").unwrap_or(rows);
    let mut lines = rows.split(|&b| b == b'\n');
    let first = lines.next().unwrap_or_default();
    lines.all(|line| line == first)
}

/// `hay` split at every whole line that is exactly `marker`: the bytes
/// before the first such line, then those after each. One pass over the
/// line breaks (a deep seed's capture is tens of MB).
fn split_at_marker_lines<'a>(hay: &'a [u8], marker: &str) -> Vec<&'a [u8]> {
    let marker = marker.as_bytes();
    let mut parts = Vec::new();
    let mut part_start = 0;
    let mut line_start = 0;
    while line_start < hay.len() {
        let line_end = hay[line_start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(hay.len(), |i| line_start + i);
        if line_end < hay.len() && &hay[line_start..line_end] == marker {
            parts.push(&hay[part_start..line_start]);
            part_start = line_end + 1;
        }
        line_start = line_end + 1;
    }
    parts.push(&hay[part_start.min(hay.len())..]);
    parts
}

/// True when a tmux error means the session (or server) is not there.
fn is_missing_target_stderr(stderr: &str) -> bool {
    stderr.contains("can't find") || is_no_server_stderr(stderr)
}

impl TmuxManager {
    /// Whether `id` names a live session. A cold server is `Ok(false)`.
    pub fn has_session(&self, id: &str) -> Result<bool, TmuxError> {
        let out = self
            .cmd()
            .args(["has-session", "-t", id])
            .output_within(self.timeouts.call)?;
        if out.status.success() {
            return Ok(true);
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        if is_missing_target_stderr(&stderr) {
            return Ok(false);
        }
        Err(TmuxError::NonZero {
            status: out.status.code().unwrap_or(-1),
            stderr: stderr.into_owned(),
        })
    }

    /// The lead pane ([`Self::lead_pane`]), its screen mode and size, and
    /// the attached control clients of `session` in one invocation.
    /// `Ok(None)` when the session (or the server) is gone.
    pub fn seed_target(&self, session: &str) -> Result<Option<SeedTarget>, TmuxError> {
        let out = self
            .cmd()
            .args([
                "list-panes",
                "-s",
                "-t",
                session,
                "-F",
                "#{pane_id}\t#{alternate_on}\t#{pane_width}\t#{pane_height}\t#{history_size}",
                ";",
                "list-clients",
                "-t",
                session,
                "-F",
                "#{client_name}\t#{client_control_mode}",
            ])
            .output_within(self.timeouts.call)?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if is_missing_target_stderr(&stderr) {
                return Ok(None);
            }
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: stderr.into_owned(),
            });
        }
        Ok(parse_seed_listing(&decode_lossy(out.stdout)))
    }

    /// Stop tmux sending `pane_id`'s output to `clients` (`refresh-client -A
    /// %N:pause`). Output written meanwhile is discarded for those clients —
    /// tmux still applies it to the pane — and so is output tmux had queued
    /// for them but not yet written. Each paused client gets a `%pause`
    /// notification, which the control bridge ignores.
    pub fn pause_control_clients(
        &self,
        pane_id: &str,
        clients: &[String],
    ) -> Result<(), TmuxError> {
        self.refresh_clients(pane_id, clients, "pause")
    }

    /// Undo [`Self::pause_control_clients`]. Each client is continued on its
    /// own, so one that has gone away cannot leave the others paused; the
    /// first error is returned after all were tried.
    pub fn resume_control_clients(
        &self,
        pane_id: &str,
        clients: &[String],
    ) -> Result<(), TmuxError> {
        let mut first_error = None;
        for client in clients {
            if let Err(error) =
                self.refresh_clients(pane_id, std::slice::from_ref(client), "continue")
            {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn refresh_clients(
        &self,
        pane_id: &str,
        clients: &[String],
        action: &str,
    ) -> Result<(), TmuxError> {
        if clients.is_empty() {
            return Ok(());
        }
        let state = format!("{pane_id}:{action}");
        let mut cmd = self.cmd();
        for (i, client) in clients.iter().enumerate() {
            if i > 0 {
                cmd.arg(";");
            }
            cmd.args(["refresh-client", "-t", client, "-A", &state]);
        }
        let out = cmd.output_within(self.timeouts.call)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(())
    }

    /// Capture `pane_id` for seeding an empty terminal: its modes, then up to
    /// `history_lines` of history and the whole screen (`capture-pane -e -J`),
    /// then — in the same command list, so tmux reads no pane output in
    /// between — continue every client in `resume`.
    ///
    /// With `resume` paused beforehand ([`Self::pause_control_clients`]),
    /// this is an exact cut of those clients' streams: everything they were
    /// sent before the pause is contained in the capture, everything after
    /// the continue is not.
    ///
    /// On `Err` the continue may not have run: callers must follow up with
    /// [`Self::resume_control_clients`].
    pub fn capture_seed(
        &self,
        pane_id: &str,
        history_lines: u32,
        resume: &[String],
    ) -> Result<PaneSeed, TmuxError> {
        let start = format!("-{history_lines}");
        let state = format!("{pane_id}:continue");
        let mut cmd = self.cmd();
        cmd.args([
            "display-message",
            "-p",
            "-t",
            pane_id,
            PANE_MODES_FORMAT,
            ";",
            "capture-pane",
            "-p",
            "-e",
            "-J",
            "-S",
            &start,
            "-E",
            "-",
            "-t",
            pane_id,
        ]);
        let pending_marker = push_pending_capture(&mut cmd, pane_id);
        for client in resume {
            cmd.args([";", "refresh-client", "-t", client, "-A", &state]);
        }
        let mut out = cmd.output_within(self.timeouts.capture_for(Some(history_lines)))?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        let pending = take_pending(&mut out.stdout, &pending_marker)
            .ok_or_else(|| TmuxError::Parse("seed: pending marker".to_string()))?;
        let split = out.stdout.iter().position(|&b| b == b'\n');
        let modes = parse_pane_modes(&String::from_utf8_lossy(
            &out.stdout[..split.unwrap_or(out.stdout.len())],
        ));
        let mut content = out.stdout;
        content.drain(..split.map_or(content.len(), |i| i + 1));
        Ok(PaneSeed {
            modes,
            content,
            alternate: None,
            pending,
        })
    }

    /// [`Self::capture_seed`] for a window that may be deep (history on
    /// demand): up to `history_lines` of history and the whole screen, the
    /// history in chunks of at most [`SEED_CAPTURE_CHUNK`] rows inside the
    /// same command list, so the cut is as exact as [`Self::capture_seed`]'s
    /// and tmux never builds one buffer for all of it. `history_size` is the
    /// pane's history as [`Self::seed_target`] saw it (see
    /// [`push_seed_captures`]); rows that scroll in before the cut are
    /// captured all the same.
    ///
    /// The history can only grow between the lookup and the cut, except at
    /// tmux's history limit, where it drops a tenth at once: if it is then
    /// shorter than the chunks reach, one would repeat its oldest row, and
    /// this returns `Err` (the continue has run; look up and capture again).
    /// The returned modes carry the history size at the cut.
    pub fn capture_seed_window(
        &self,
        pane_id: &str,
        history_lines: u32,
        history_size: u32,
        resume: &[String],
    ) -> Result<PaneSeed, TmuxError> {
        self.capture_seed_window_chunked(
            pane_id,
            history_lines,
            history_size,
            resume,
            SEED_CAPTURE_CHUNK,
        )
    }

    fn capture_seed_window_chunked(
        &self,
        pane_id: &str,
        history_lines: u32,
        history_size: u32,
        resume: &[String],
        chunk: u32,
    ) -> Result<PaneSeed, TmuxError> {
        let state = format!("{pane_id}:continue");
        let mut cmd = self.cmd();
        cmd.args(["display-message", "-p", "-t", pane_id, PANE_MODES_FORMAT]);
        let captures =
            push_seed_captures(&mut cmd, pane_id, history_lines, history_size, true, chunk);
        let pending_marker = push_pending_capture(&mut cmd, pane_id);
        for client in resume {
            cmd.args([";", "refresh-client", "-t", client, "-A", &state]);
        }
        let mut out = cmd.output_within(self.timeouts.capture_for(Some(history_lines)))?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        let pending = take_pending(&mut out.stdout, &pending_marker)
            .ok_or_else(|| TmuxError::Parse("seed: pending marker".to_string()))?;
        let split = out.stdout.iter().position(|&b| b == b'\n');
        let modes = parse_pane_modes(&String::from_utf8_lossy(
            &out.stdout[..split.unwrap_or(out.stdout.len())],
        ));
        if let Some(needed) = captures.needed.filter(|&n| modes.history_size < n) {
            return Err(TmuxError::Parse(format!(
                "seed: history shrank to {} rows under a chunked capture reaching {needed}",
                modes.history_size
            )));
        }
        let mut content = out.stdout;
        content.drain(..split.map_or(content.len(), |i| i + 1));
        if captures.chunks > 1 {
            content = captures
                .join(&content)
                .ok_or_else(|| TmuxError::Parse("seed: chunked capture markers".to_string()))?;
        }
        Ok(PaneSeed {
            modes,
            content,
            alternate: None,
            pending,
        })
    }

    /// Whether this tmux expands formats in `capture-pane -S`/`-E`, which a
    /// two-phase capture addresses rows with ([`absolute_row`]). tmux 3.7b
    /// does; one that does not reads the value as invalid and captures the
    /// screen instead, or fails. Asked once per manager (on `pane_id`, a pane
    /// at least two rows high): the probe names one row with a format, and
    /// only a tmux that expanded it prints exactly one row.
    pub fn capture_takes_row_formats(&self, pane_id: &str) -> bool {
        if let Some(&known) = self.row_formats.get() {
            return known;
        }
        let Ok(out) = self
            .cmd()
            .args(["capture-pane", "-p", "-t", pane_id])
            .args(["-S", "#{e|+:0,1}", "-E", "#{e|+:0,1}"])
            .output_within(self.timeouts.call)
        else {
            return false;
        };
        if !out.status.success() {
            return false;
        }
        #[allow(clippy::naive_bytecount)]
        let rows = out.stdout.iter().filter(|&&b| b == b'\n').count();
        let known = rows == 1;
        let _ = self.row_formats.set(known);
        known
    }

    /// The first phase of a deep seed, run before the cut so it holds no
    /// live output and blocks the tmux server for one chunk at a time:
    /// the rows of the newest `history_lines` of history except the newest
    /// [`SEED_CAPTURE_CHUNK`], in separate tmux calls of at most that many
    /// rows, oldest first, addressed by absolute row ([`absolute_row`]) so
    /// output arriving between calls moves nothing. `history_size` and
    /// `width` are the pane's as [`Self::seed_target`] saw them (after the
    /// size settled).
    ///
    /// Every call also reads `#{history_size}` and the pane's width, and the
    /// rows on each side of its seams. If tmux trimmed its history meanwhile
    /// (at its limit it drops a tenth at once, shifting every absolute row),
    /// or the pane was resized, a seam no longer matches and this returns
    /// `Ok(None)`: capture the window in one phase instead. Also `Ok(None)`
    /// when there is no older part or this tmux cannot address rows so.
    pub fn capture_seed_head(
        &self,
        pane_id: &str,
        history_lines: u32,
        history_size: u32,
        width: u32,
    ) -> Result<Option<SeedHead>, TmuxError> {
        self.capture_seed_head_chunked(
            pane_id,
            history_lines,
            SEED_CAPTURE_CHUNK,
            history_size,
            width,
            SEED_CAPTURE_CHUNK,
        )
    }

    fn capture_seed_head_chunked(
        &self,
        pane_id: &str,
        history_lines: u32,
        keep: u32,
        history_size: u32,
        width: u32,
        chunk: u32,
    ) -> Result<Option<SeedHead>, TmuxError> {
        let start = history_size.saturating_sub(history_lines);
        let end = history_size.saturating_sub(keep);
        if end <= start || !self.capture_takes_row_formats(pane_id) {
            return Ok(None);
        }
        let chunk = chunk.max(1);
        let mut head = SeedHead {
            start,
            end,
            width,
            history_size,
            ..SeedHead::default()
        };
        let mut from = start;
        while from < end {
            let last = from.saturating_add(chunk).min(end) - 1;
            let marker = seed_marker();
            let mut cmd = self.cmd();
            cmd.args([
                "display-message",
                "-p",
                "-t",
                pane_id,
                "#{history_size}\t#{pane_width}\t#{history_limit}",
            ]);
            let capture = |cmd: &mut std::process::Command, flags: &[&str], rows: (u32, u32)| {
                cmd.args([";", "display-message", "-p", "-t", pane_id, &marker, ";"]);
                cmd.arg("capture-pane").args(flags);
                cmd.args(["-S", &absolute_row(rows.0), "-E", &absolute_row(rows.1)]);
                cmd.args(["-t", pane_id]);
            };
            let joined = from > start;
            if joined {
                capture(&mut cmd, &["-p"], seam_rows(from - 1));
            }
            capture(&mut cmd, &["-p"], seam_rows(last));
            capture(&mut cmd, &["-p", "-J"], (last, last + 1));
            capture(&mut cmd, &["-p", "-e", "-J"], (from, last));
            let out = cmd.output_within(self.timeouts.capture)?;
            if !out.status.success() {
                return Err(TmuxError::NonZero {
                    status: out.status.code().unwrap_or(-1),
                    stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                });
            }
            let Some(split) = out.stdout.iter().position(|&b| b == b'\n') else {
                return Ok(None);
            };
            let head_line = String::from_utf8_lossy(&out.stdout[..split]).into_owned();
            let mut fields = head_line.split(SEP).map(|f| f.trim().parse::<u32>().ok());
            let (Some(Some(now)), Some(Some(now_width)), Some(Some(limit))) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Ok(None);
            };
            let parts = split_at_marker_lines(&out.stdout[split + 1..], &marker);
            let expected = if joined { 5 } else { 4 };
            if parts.len() != expected || !parts[0].is_empty() {
                return Ok(None);
            }
            let mut parts = parts[1..].iter();
            let seam_before = if joined { parts.next() } else { None };
            let (Some(seam_after), Some(probe), Some(rows)) =
                (parts.next(), parts.next(), parts.next())
            else {
                return Ok(None);
            };
            // History only grows unless tmux trimmed it; the rows before this
            // chunk must be the ones the last call ended with.
            if now_width != width
                || now < head.history_size
                || seam_before.is_some_and(|seam| *seam != head.seam.as_slice())
                || (head.history_limit != 0 && limit != head.history_limit)
            {
                return Ok(None);
            }
            push_chunk(&mut head.content, rows, probe_wraps(probe));
            head.seam = seam_after.to_vec();
            head.seams.push((last, seam_after.to_vec()));
            head.history_size = now;
            head.history_limit = limit;
            from = last + 1;
        }
        Ok(Some(head))
    }

    /// The second phase of a deep seed, under the cut: the rows from
    /// `head.end` to the end of the screen, the modes, and the continue of
    /// every client in `resume`, in ONE command list (the exact cut of
    /// [`Self::capture_seed`]). Returns the rows from `head.end` on; the
    /// window is the head's `content` followed by them (kept apart so the
    /// caller can prepare the head's rows before the cut). The returned
    /// modes carry tmux's history size at the cut.
    ///
    /// The same command list re-reads every chunk's last rows. tmux keeps no
    /// count of rows ever written, only the size, and a trim at the history
    /// limit (a tenth of the history at once, moving every absolute row by
    /// that step) is invisible to the size once enough output refilled it.
    /// So each seam must be where the head found it and at none of the
    /// places one or more trims would have moved it (where the true rows
    /// would then be). Otherwise — a seam moved or is ambiguous (blank or
    /// repeating rows), every seam is one repeated line, the history shrank
    /// (a clear), or the pane's width changed — this returns `Err`: the
    /// continue has run; take the window in one phase.
    pub fn capture_seed_after(
        &self,
        pane_id: &str,
        head: &SeedHead,
        resume: &[String],
    ) -> Result<PaneSeed, TmuxError> {
        let marker = seed_marker();
        let state = format!("{pane_id}:continue");
        let step = head.trim_step();
        let mut cmd = self.cmd();
        cmd.args(["display-message", "-p", "-t", pane_id, PANE_MODES_FORMAT]);
        // Every seam where the head found it, then where each number of
        // trims would have moved it (as far as those rows exist).
        let mut checks = Vec::new();
        for (last, rows) in &head.seams {
            let (from, to) = seam_rows(*last);
            let mut shift = 0;
            loop {
                cmd.args([";", "display-message", "-p", "-t", pane_id, &marker, ";"]);
                cmd.args(["capture-pane", "-p", "-S", &absolute_row(from - shift)]);
                cmd.args(["-E", &absolute_row(to - shift), "-t", pane_id]);
                checks.push((rows.as_slice(), shift));
                shift += step;
                if shift > from {
                    break;
                }
            }
        }
        cmd.args([";", "display-message", "-p", "-t", pane_id, &marker, ";"]);
        cmd.args([
            "capture-pane",
            "-p",
            "-e",
            "-J",
            "-S",
            &absolute_row(head.end),
        ]);
        cmd.args(["-E", "-", "-t", pane_id]);
        let pending_marker = push_pending_capture(&mut cmd, pane_id);
        for client in resume {
            cmd.args([";", "refresh-client", "-t", client, "-A", &state]);
        }
        let mut out = cmd.output_within(self.timeouts.capture)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        let moved = |why: &str| TmuxError::Parse(format!("seed: two phases refused: {why}"));
        let pending = take_pending(&mut out.stdout, &pending_marker)
            .ok_or_else(|| moved("pending marker"))?;
        let split = out
            .stdout
            .iter()
            .position(|&b| b == b'\n')
            .ok_or_else(|| moved("no modes"))?;
        let modes = parse_pane_modes(&String::from_utf8_lossy(&out.stdout[..split]));
        let parts = split_at_marker_lines(&out.stdout[split + 1..], &marker);
        if parts.len() != checks.len() + 2 || !parts[0].is_empty() {
            return Err(moved("markers"));
        }
        if modes.width != head.width {
            return Err(moved("the pane was resized"));
        }
        if modes.history_size < head.history_size {
            return Err(moved("the history shrank"));
        }
        // tmux has no count of rows ever written, only the size, so a trim
        // (which drops a tenth of the history and moves every row by that
        // step) is invisible to the size once enough output refilled it.
        // It is visible in the rows: a seam must be where it was found, and
        // at none of the places a trim would have moved it — if it is, the
        // rows cannot tell which, and the seed is taken in one phase.
        for ((rows, shift), found) in checks.iter().zip(&parts[1..]) {
            let here = *found == *rows;
            if *shift == 0 && !here {
                return Err(moved("a seam moved"));
            }
            if *shift > 0 && here {
                return Err(moved("a seam also matches a trim step earlier"));
            }
        }
        // Rows that are one line repeated prove no position at all.
        if head.seams.iter().all(|(_, rows)| repeats_one_line(rows)) {
            return Err(moved("the seams are one line repeated"));
        }
        let tail = parts[parts.len() - 1];
        Ok(PaneSeed {
            modes,
            content: tail.to_vec(),
            alternate: None,
            pending,
        })
    }

    /// [`Self::capture_seed`] for a pane on the alternate screen (a
    /// full-screen program: vim, less, an alternate-screen harness): its
    /// modes, its normal buffer — up to `history_lines` of history and the
    /// normal screen tmux saved when the program switched — and the
    /// program's visible frame, then the continue of every client in
    /// `resume`, all in ONE command list (the same exact cut).
    ///
    /// `history_size` is the pane's history as [`Self::seed_target`] saw it.
    /// It cannot have grown since (tmux collects no history on the alternate
    /// screen), and it decides whether the history is captured at all: with
    /// none, `-E -1` would clamp to the frame's first row.
    ///
    /// When the program left the alternate screen after the lookup, the
    /// returned modes say so (`alternate_on` false) and the captures are not
    /// a seed; the caller retries. On `Err` the continue may not have run, as
    /// with [`Self::capture_seed`].
    pub fn capture_seed_alternate(
        &self,
        pane_id: &str,
        history_lines: u32,
        history_size: u32,
        resume: &[String],
    ) -> Result<PaneSeed, TmuxError> {
        let state = format!("{pane_id}:continue");
        let marker = format!(
            "@@raum-seed-{}-{}@@",
            std::process::id(),
            SEED_CAPTURE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let capture = ["capture-pane", "-p", "-e", "-J"];
        let mut cmd = self.cmd();
        cmd.args(["display-message", "-p", "-t", pane_id, PANE_MODES_FORMAT]);
        // Chunked as in `capture_seed_window`. The history cannot change on
        // the alternate screen; a program that left it meanwhile makes the
        // result unusable anyway (the modes say so).
        let captures = (history_size > 0).then(|| {
            push_seed_captures(
                &mut cmd,
                pane_id,
                history_lines,
                history_size,
                false,
                SEED_CAPTURE_CHUNK,
            )
        });
        cmd.args([";", "display-message", "-p", "-t", pane_id, &marker, ";"])
            .args(capture)
            .args(["-a", "-q", "-t", pane_id])
            .args([";", "display-message", "-p", "-t", pane_id, &marker, ";"])
            .args(capture)
            .args(["-t", pane_id]);
        let pending_marker = push_pending_capture(&mut cmd, pane_id);
        for client in resume {
            cmd.args([";", "refresh-client", "-t", client, "-A", &state]);
        }
        let mut out = cmd.output_within(self.timeouts.capture_for(Some(history_lines)))?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        let markers = || TmuxError::Parse("alternate seed: markers missing".to_string());
        let pending = take_pending(&mut out.stdout, &pending_marker).ok_or_else(markers)?;
        let mut seed = parse_alternate_seed_with(&out.stdout, &marker, captures.as_ref())
            .ok_or_else(markers)?;
        seed.pending = pending;
        Ok(seed)
    }

    /// The pane's normal buffer — up to `history_lines` of history and the
    /// normal screen — as a replayable stream: `capture-pane -e -J`, rows
    /// joined by CRLF (no line break after the last row), ending in an SGR
    /// reset. Written into an empty terminal of the pane's width it
    /// reproduces the history and the screen. While the pane is on the
    /// alternate screen, the normal screen is the one saved underneath it
    /// (`-a`) and the alternate frame is left out.
    ///
    /// This is the on-disk snapshot format (`raum_core::snapshot_store`).
    pub fn capture_normal_buffer(
        &self,
        id: &str,
        history_lines: u32,
    ) -> Result<Vec<u8>, TmuxError> {
        // The session's lead pane, the one its native terminal shows.
        let target = self.lead_target(id)?;
        let id = target.as_str();
        let start = format!("-{history_lines}");
        let out = self
            .cmd()
            .args([
                "display-message",
                "-p",
                "-t",
                id,
                "#{alternate_on}\t#{history_size}",
                ";",
                "capture-pane",
                "-p",
                "-e",
                "-J",
                "-S",
                &start,
                "-E",
                "-",
                "-t",
                id,
            ])
            .output_within(self.timeouts.capture_for(Some(history_lines)))?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        let split = out.stdout.iter().position(|&b| b == b'\n');
        let head =
            String::from_utf8_lossy(&out.stdout[..split.unwrap_or(out.stdout.len())]).into_owned();
        let mut fields = head.split(SEP);
        let alternate_on = fields.next().is_some_and(|f| f.trim() == "1");
        let history_size: u32 = fields
            .next()
            .and_then(|f| f.trim().parse().ok())
            .unwrap_or(0);
        let mut rows = out.stdout;
        rows.drain(..split.map_or(rows.len(), |i| i + 1));
        if alternate_on {
            // The capture above holds the history and the *alternate* frame.
            // History alone is `-E -1` (only when there is any: with an empty
            // history tmux clamps `-1` to the first screen row), and the
            // normal screen is the grid tmux saved on entering the alternate
            // screen.
            rows.clear();
            if history_size > 0 {
                rows.extend(self.capture_rows(id, &["-S", &start, "-E", "-1"])?);
            }
            rows.extend(self.capture_rows(id, &["-a", "-q"])?);
        }
        Ok(replayable_rows(rows))
    }

    /// `capture-pane -p -e -J <range> -t id`, rows LF-terminated.
    fn capture_rows(&self, id: &str, range: &[&str]) -> Result<Vec<u8>, TmuxError> {
        let out = self
            .cmd()
            .args(["capture-pane", "-p", "-e", "-J"])
            .args(range)
            .args(["-t", id])
            .output_within(self.timeouts.capture)?;
        if !out.status.success() {
            return Err(TmuxError::NonZero {
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(out.stdout)
    }
}

/// Parse [`TmuxManager::seed_target`]'s output: the display line, then one
/// line per client. `None` when the display line names no pane (tmux expands
/// the format against nothing for a target it cannot resolve).
/// A tmux pane id (`%N`), as opposed to a session name.
fn is_pane_id(target: &str) -> bool {
    target
        .strip_prefix('%')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The number of a `%N` pane id, if it is one.
fn pane_number(pane: &str) -> Option<u64> {
    pane.trim().strip_prefix('%')?.parse().ok()
}

/// The lead pane's line among `%N<SEP>row` lines: the lowest pane id (see
/// [`TmuxManager::lead_pane`]). Lines that do not start with a pane id are
/// skipped. Returns `(pane id, row)`; `row` is empty for a bare `%N` line.
fn lead_row(listing: &str) -> Option<(&str, &str)> {
    listing
        .lines()
        .filter_map(|raw| {
            let line = raw.trim_end_matches('\r');
            let (pane, row) = line.split_once(SEP).unwrap_or((line, ""));
            Some((pane_number(pane)?, pane.trim(), row))
        })
        .min_by_key(|(number, ..)| *number)
        .map(|(_, pane, row)| (pane, row))
}

/// `<session><SEP>%N<SEP>row` lines narrowed to each session's lead pane
/// (the lowest pane id), returned as `row` lines.
fn lead_rows_per_session(listing: &str) -> String {
    let mut lead: HashMap<&str, (u64, &str)> = HashMap::new();
    for raw in listing.lines() {
        let line = raw.trim_end_matches('\r');
        let mut parts = line.splitn(3, SEP);
        let (Some(session), Some(pane), Some(row)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Some(number) = pane_number(pane) else {
            continue;
        };
        lead.entry(session)
            .and_modify(|kept| {
                if number < kept.0 {
                    *kept = (number, row);
                }
            })
            .or_insert((number, row));
    }
    let mut kept = String::with_capacity(listing.len());
    for (_, row) in lead.into_values() {
        kept.push_str(row);
        kept.push('\n');
    }
    kept
}

/// [`TmuxManager::seed_target`]'s output: a `%N<SEP>…` row per pane of the
/// session, then one row per client. Narrowed to the lead pane's row (the
/// lowest id) followed by the client rows, in [`parse_seed_target`]'s form.
fn parse_seed_listing(stdout: &str) -> Option<SeedTarget> {
    let (pane, row) = lead_row(stdout)?;
    let mut narrowed = format!("{pane}{SEP}{row}\n");
    for raw in stdout.lines() {
        let line = raw.trim_end_matches('\r');
        let first = line.split_once(SEP).map_or(line, |(first, _)| first);
        if pane_number(first).is_none() {
            narrowed.push_str(line);
            narrowed.push('\n');
        }
    }
    parse_seed_target(&narrowed)
}

fn parse_seed_target(stdout: &str) -> Option<SeedTarget> {
    let mut lines = stdout.lines();
    let head = lines.next()?;
    let mut fields = head.trim_end_matches('\r').split(SEP);
    let pane_id = fields.next()?.trim().to_string();
    if !pane_id.starts_with('%') {
        return None;
    }
    let alternate_on = fields.next().is_some_and(|f| f.trim() == "1");
    let width = fields
        .next()
        .and_then(|f| f.trim().parse().ok())
        .unwrap_or(0);
    let height = fields
        .next()
        .and_then(|f| f.trim().parse().ok())
        .unwrap_or(0);
    let history_size = fields
        .next()
        .and_then(|f| f.trim().parse().ok())
        .unwrap_or(0);
    let control_clients = lines
        .filter_map(|line| {
            let (name, control) = line.trim_end_matches('\r').split_once(SEP)?;
            (control.trim() == "1" && !name.trim().is_empty()).then(|| name.trim().to_string())
        })
        .collect();
    Some(SeedTarget {
        pane_id,
        alternate_on,
        width,
        height,
        control_clients,
        history_size,
    })
}

/// The `send-keys -l` arguments that type `text` as it is. tmux reads an
/// argument that ends in `;` as a command separator and drops the `;` (`ls;`
/// would type `ls`), so each `;` goes as its own escaped `\;` argument;
/// `send-keys` joins its arguments with nothing between them.
fn literal_key_args(text: &str) -> Vec<&str> {
    let mut args = Vec::new();
    for (i, piece) in text.split(';').enumerate() {
        if i > 0 {
            args.push("\\;");
        }
        if !piece.is_empty() {
            args.push(piece);
        }
    }
    args
}

/// [`parse_alternate_seed_with`] for a history captured in one piece.
#[cfg(test)]
fn parse_alternate_seed(stdout: &[u8], marker: &str) -> Option<PaneSeed> {
    parse_alternate_seed_with(stdout, marker, None)
}

/// Split [`TmuxManager::capture_seed_alternate`]'s output: the modes line,
/// the history rows (absent when there is no history; laid out as
/// `captures` planned, see [`SeedCaptures::join`]), a marker line, the saved
/// normal screen's rows, a marker line, the frame's rows. `None` when a
/// marker is missing.
fn parse_alternate_seed_with(
    stdout: &[u8],
    marker: &str,
    captures: Option<&SeedCaptures>,
) -> Option<PaneSeed> {
    let split = stdout.iter().position(|&b| b == b'\n')?;
    let modes = parse_pane_modes(&String::from_utf8_lossy(&stdout[..split]));
    let rest = &stdout[split + 1..];
    let mut line = Vec::with_capacity(marker.len() + 1);
    line.extend_from_slice(marker.as_bytes());
    line.push(b'\n');
    // A marker is always a whole line: at the start, or right after an LF.
    let find = |hay: &[u8]| -> Option<usize> {
        let mut from = 0;
        while from + line.len() <= hay.len() {
            let at = from + hay[from..].windows(line.len()).position(|w| w == line)?;
            if at == 0 || hay[at - 1] == b'\n' {
                return Some(at);
            }
            from = at + 1;
        }
        None
    };
    let first = find(rest)?;
    let history = match captures {
        Some(captures) if captures.chunks > 1 => captures.join(&rest[..first])?,
        _ => rest[..first].to_vec(),
    };
    let rest = &rest[first + line.len()..];
    let second = find(rest)?;
    let saved_screen = &rest[..second];
    let frame = &rest[second + line.len()..];
    let mut content = history;
    content.extend_from_slice(saved_screen);
    Some(PaneSeed {
        modes,
        content,
        alternate: Some(frame.to_vec()),
        pending: Vec::new(),
    })
}

/// LF-terminated capture rows → rows joined by CRLF with no break after the
/// last one, then an SGR reset. Empty input stays empty.
fn replayable_rows(mut rows: Vec<u8>) -> Vec<u8> {
    if rows.is_empty() {
        return rows;
    }
    if rows.last() == Some(&b'\n') {
        rows.pop();
    }
    let mut out = rewrite_lf_to_crlf(rows);
    out.extend_from_slice(b"\x1b[0m");
    out
}

/// Turn every `\n` into `\r\n` so a capture replays into a terminal with the
/// carriage returns a real terminal would have seen. Copies the runs between
/// newlines wholesale instead of pushing byte by byte, and sizes the output
/// exactly — a full-scrollback capture is megabytes.
fn rewrite_lf_to_crlf(bytes: Vec<u8>) -> Vec<u8> {
    // ponytail: clippy's fix for this scan is the `bytecount` crate — a whole
    // dependency for a pass that costs less than the copy right below it.
    #[allow(clippy::naive_bytecount)]
    let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
    if newlines == 0 {
        return bytes;
    }
    let mut crlf = Vec::with_capacity(bytes.len() + newlines);
    let mut rest = bytes.as_slice();
    while let Some(i) = rest.iter().position(|&b| b == b'\n') {
        crlf.extend_from_slice(&rest[..i]);
        crlf.extend_from_slice(b"\r\n");
        rest = &rest[i + 1..];
    }
    crlf.extend_from_slice(rest);
    crlf
}

/// Captures are almost always valid UTF-8; take ownership of the buffer
/// instead of copying it, and only pay for the lossy rewrite when the pane
/// really did emit invalid bytes.
fn decode_lossy(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Parse one `#{pane_dead}:#{pane_dead_status}` answer: `Ok(Some(code))`
/// dead, `Ok(None)` running, `Err` when tmux resolved no pane at all.
///
/// `display-message -t` is CANFAIL in tmux: for a target that does not exist
/// it still exits 0 and expands the format against nothing, printing a bare
/// `:`. Reading that as "running" made a session that was gone from a WARM
/// server look alive, so recovering it skipped the provider resume, fell
/// through to a plain reattach and died on `not-found`. Only an explicit
/// `0`/`1` in `pane_dead` is an answer.
fn parse_pane_dead_probe(stdout: &str) -> Result<Option<i32>, ()> {
    let (dead, status) = stdout.trim().split_once(':').ok_or(())?;
    match dead.trim() {
        "1" => Ok(Some(status.trim().parse().unwrap_or(-1))),
        "0" => Ok(None),
        _ => Err(()),
    }
}

/// Parse [`DEAD_POLL_FORMAT`] rows into `session name -> exit code`, where
/// `None` means the pane is still running. Mirrors the per-session
/// [`TmuxManager::check_pane_dead`] parse: only `pane_dead == 1` counts as
/// dead, and an unparsable `pane_dead_status` degrades to `-1`.
fn parse_panes_dead(stdout: &str) -> HashMap<String, Option<i32>> {
    let mut out = HashMap::new();
    for raw in stdout.lines() {
        let mut parts = raw.trim_end_matches('\r').splitn(4, SEP);
        let Some(name) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let dead = parts.next().is_some_and(|s| s.trim() == "1");
        let code = dead.then(|| {
            parts
                .next()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(-1)
        });
        out.insert(name.to_string(), code);
    }
    out
}

fn parse_pane_context(stdout: &str) -> PaneContext {
    let trimmed = stdout.trim_end_matches(['\r', '\n']);
    let mut parts = trimmed.splitn(4, SEP);
    let current_command = parts.next().unwrap_or("").trim().to_string();
    let current_path = parts.next().unwrap_or("").trim().to_string();
    let pane_title = parts.next().unwrap_or("").trim().to_string();
    let window_name = parts.next().unwrap_or("").trim().to_string();
    PaneContext {
        current_command,
        current_path,
        pane_title,
        window_name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// No `send-keys` argument may end in `;`: tmux would read it as a
    /// command separator and drop it.
    #[test]
    fn literal_key_args_send_each_semicolon_escaped_on_its_own() {
        assert_eq!(literal_key_args("!"), ["!"]);
        assert_eq!(literal_key_args("ls; pwd"), ["ls", "\\;", " pwd"]);
        assert_eq!(literal_key_args("a;;b;"), ["a", "\\;", "\\;", "b", "\\;"]);
        assert_eq!(literal_key_args(";"), ["\\;"]);
        assert_eq!(literal_key_args("x\\"), ["x\\"]);
    }

    /// Records are split on the per-call marker only, screen text that
    /// looks like an older marker stays screen text, and a record tmux
    /// answered for a different session than the one asked is dropped.
    #[test]
    fn parse_screens_splits_records_and_tolerates_a_missing_pane() {
        let out = "@@m-2@@\t0\ts0\t✳ Fix tests\nline a\n@@m-1@@\t9\told marker\n\n@@m-2@@\t1\ts1\t\nonly row\n@@m-2@@\t2\ts0\tanswered for another session\nnot mine\n";
        let screens = parse_screens(out, "@@m-2@@", &["s0", "s1", "s2"]);
        assert_eq!(screens.len(), 2);
        assert_eq!(screens["s0"].title, "✳ Fix tests");
        assert_eq!(screens["s0"].text, "line a\n@@m-1@@\t9\told marker\n\n");
        assert_eq!(screens["s1"].title, "");
        assert_eq!(screens["s1"].text, "only row\n");
        assert!(!screens.contains_key("s2"));
    }

    /// The disclaim is opt-in, and the flag is shared across clones — the
    /// startup sync sets it on the managed `Arc<TmuxManager>` while the spawn
    /// paths hold their own clones, so a per-instance copy would silently
    /// ignore the user's setting.
    #[test]
    fn tcc_disclaim_is_off_by_default_and_shared_across_clones() {
        assert!(!TmuxManager::default().disclaim_tcc.load(Ordering::Relaxed));

        let mgr = TmuxManager::with_socket("raum-tcc-flag-test");
        assert!(!mgr.disclaim_tcc.load(Ordering::Relaxed));

        let clone = mgr.clone();
        mgr.set_disclaim_tcc(true);
        assert!(clone.disclaim_tcc.load(Ordering::Relaxed));
        clone.set_disclaim_tcc(false);
        assert!(!mgr.disclaim_tcc.load(Ordering::Relaxed));
    }

    /// The batched `list-panes -a` calls replace per-session `display-message`
    /// forks, so their format strings are the whole contract — a typo'd
    /// `#{...}` yields empty tab labels and a permanently-alive dead poll
    /// without failing anything. Only a live server can prove them, so this
    /// stages two real sessions and reads them back. Skipped without `tmux`.
    #[test]
    fn batched_pane_queries_read_back_from_a_live_server() {
        if Command::new("tmux").arg("-V").output().is_err() {
            return;
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mgr = TmuxManager::with_socket(format!("raum-batch-{}-{nanos}", std::process::id()));
        let _server = KillServerOnDrop(mgr.clone());
        for id in ["batch-a", "batch-b"] {
            mgr.new_session(id, std::path::Path::new("/tmp"), None, Some((80, 24)))
                .expect("new_session");
        }

        // tmux fills `pane_current_command` / `pane_current_path` from the
        // pane's process once its shell has exec'd, so a read taken in the
        // same millisecond as `new-session` can legitimately come back blank
        // under load. Poll for the populated state instead of racing it — a
        // genuinely broken format never populates and still fails here.
        let mut ctx = HashMap::new();
        for _ in 0..40 {
            ctx = mgr.pane_context_all().expect("pane_context_all");
            let ready = ["batch-a", "batch-b"].iter().all(|id| {
                ctx.get(*id)
                    .is_some_and(|p| !p.current_command.is_empty() && !p.current_path.is_empty())
            });
            if ready {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(ctx.len(), 2, "one row per live session, got {ctx:?}");
        for id in ["batch-a", "batch-b"] {
            let pane = ctx.get(id).expect("session present in the batch");
            // tmux resolves the login shell here; the field must not be the
            // empty string a wrongly keyed format would produce.
            assert!(!pane.current_command.is_empty(), "{id}: {pane:?}");
            // macOS resolves `/tmp` to `/private/tmp`, hence the suffix match.
            assert!(pane.current_path.ends_with("/tmp"), "{id}: {pane:?}");
        }
        // Same values the per-session call reports.
        assert_eq!(
            mgr.pane_context("batch-a")
                .expect("pane_context")
                .pane_title,
            ctx["batch-a"].pane_title
        );

        let alive = mgr.check_pane_dead_polled("batch-a");
        assert!(matches!(alive, Ok(None)), "live pane, got {alive:?}");
        // A session that was never created is "gone", not "alive".
        assert!(mgr.check_pane_dead_polled("batch-nope").is_err());

        // A harness teammate pane that exits must not read as the session
        // dying — the monitor would kill the user's live pane and delete its
        // snapshot. `remain-on-exit` is already on from `new_session`.
        mgr.cmd()
            .args(["split-window", "-t", "batch-a", "-d", "sh", "-c", "exit 3"])
            .output()
            .expect("split-window");
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(mgr.check_pane_dead("batch-a").expect("probe"), None);
        let mgr2 = TmuxManager::with_socket(mgr.socket.clone());
        let polled = mgr2.check_pane_dead_polled("batch-a");
        assert!(
            matches!(polled, Ok(None)),
            "dead teammate pane leaked into the session's verdict: {polled:?}"
        );
        // Same narrowing on the context read: the foreign pane must not add a
        // second row for batch-a, nor overwrite the lead pane's.
        let ctx = mgr2.pane_context_all().expect("pane_context_all");
        assert_eq!(ctx.len(), 2, "foreign pane leaked a row: {ctx:?}");
    }

    /// Wait up to 5 s for `done`.
    fn wait_until(mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        done()
    }

    /// A tool splits raum's window and makes its helper pane active (no
    /// `-d`), then the helper exits. Everything that answers for the session
    /// follows its lead pane: the session is not reported dead, the launch,
    /// context and seed are the lead's — and the lead's own death is still
    /// reported, by the probe and by the shared poll.
    #[test]
    fn an_active_helper_pane_that_exits_never_answers_for_the_session() {
        if Command::new("tmux").arg("-V").output().is_err() {
            return;
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mgr = TmuxManager::with_socket(format!("raum-lead-{}-{nanos}", std::process::id()));
        let _server = KillServerOnDrop(mgr.clone());
        mgr.new_session("lead", std::path::Path::new("/tmp"), None, Some((80, 24)))
            .expect("new_session");
        mgr.new_session("other", std::path::Path::new("/tmp"), None, Some((80, 24)))
            .expect("new_session");
        mgr.respawn_with("lead", "sleep 60").expect("respawn");
        let lead = mgr.lead_pane("lead").expect("lead").expect("a pane");

        let split = mgr
            .cmd()
            .args([
                "split-window",
                "-t",
                "lead",
                "sh",
                "-c",
                "sleep 0.3; exit 3",
            ])
            .output()
            .expect("split-window");
        assert!(split.status.success(), "split-window failed");
        let active = mgr
            .cmd()
            .args(["display-message", "-p", "-t", "lead", "#{pane_id}"])
            .output()
            .expect("display-message");
        let helper = String::from_utf8_lossy(&active.stdout).trim().to_string();
        assert_ne!(helper, lead, "the helper must be the active pane");
        assert_eq!(mgr.lead_pane("lead").expect("lead"), Some(lead.clone()));
        let leads = mgr.lead_panes().expect("lead_panes");
        assert_eq!(leads.len(), 2, "one row per session: {leads:?}");
        assert_eq!(leads["lead"], lead, "the active helper is not the lead");
        assert_eq!(
            Some(leads["other"].clone()),
            mgr.lead_pane("other").expect("other")
        );
        // The screen reader reads the lead pane too, keyed by session, and
        // a session that is not there neither answers nor cuts the batch.
        let titled = mgr
            .cmd()
            .args(["select-pane", "-t", &helper, "-T", "RAUM_HELPER_TITLE"])
            .output()
            .expect("select-pane -T");
        assert!(titled.status.success());
        let screens = mgr
            .capture_screens(&["gone", "lead", "other"])
            .expect("capture_screens");
        assert!(!screens.contains_key("gone"));
        assert!(screens.contains_key("other"), "{screens:?}");
        assert_ne!(
            screens["lead"].title, "RAUM_HELPER_TITLE",
            "read the helper pane"
        );
        assert_eq!(
            mgr.lead_pane(&helper).expect("pane id"),
            Some(helper.clone())
        );
        assert_eq!(
            mgr.seed_target("lead")
                .expect("seed")
                .expect("session")
                .pane_id,
            lead
        );

        // The helper dies (remain-on-exit keeps it, dead, in the window).
        assert!(
            wait_until(|| {
                let out = mgr
                    .cmd()
                    .args(["display-message", "-p", "-t", &helper, "#{pane_dead}"])
                    .output()
                    .expect("display-message");
                String::from_utf8_lossy(&out.stdout).trim() == "1"
            }),
            "the helper pane never exited"
        );
        assert_eq!(mgr.check_pane_dead("lead").expect("probe"), None);
        let polled = TmuxManager::with_socket(mgr.socket.clone()).check_pane_dead_polled("lead");
        assert!(
            matches!(polled, Ok(None)),
            "helper death leaked: {polled:?}"
        );
        assert_eq!(mgr.check_panes_dead_all().expect("all")["lead"], None);
        let launch = mgr.pane_launch("lead").expect("launch");
        assert!(
            !launch.dead && launch.start_command.contains("sleep 60"),
            "{launch:?}"
        );
        let ctx = mgr.pane_context_all().expect("pane_context_all");
        assert_eq!(ctx.len(), 2, "the helper added a row: {ctx:?}");
        assert_eq!(
            ctx["lead"].current_command,
            mgr.pane_context("lead").expect("context").current_command
        );

        // The lead's own death: `respawn_with` replaces the lead pane's
        // process (not the active helper's), and its exit is reported.
        mgr.respawn_with("lead", "exit 7").expect("respawn lead");
        assert!(
            wait_until(|| mgr.check_pane_dead("lead").ok().flatten() == Some(7)),
            "the lead pane's death was not reported: {:?}",
            mgr.check_pane_dead("lead")
        );
        let polled = TmuxManager::with_socket(mgr.socket.clone()).check_pane_dead_polled("lead");
        assert!(
            matches!(polled, Ok(Some(7))),
            "poll missed the lead's death: {polled:?}"
        );
        assert_eq!(mgr.check_pane_dead("other").expect("other"), None);
    }

    #[test]
    fn the_lowest_pane_id_leads_each_session() {
        assert_eq!(lead_row("%12\tb\n%3\ta\n%7\tc\n"), Some(("%3", "a")));
        assert_eq!(lead_row("%4\n"), Some(("%4", "")));
        assert_eq!(lead_row("\t\n"), None);
        assert_eq!(lead_row(""), None);
        let rows = lead_rows_per_session("s\t%9\thelper\ns\t%2\tlead\nt\t%5\tonly\nbad\n");
        let mut rows: Vec<&str> = rows.lines().collect();
        rows.sort_unstable();
        assert_eq!(rows, ["lead", "only"]);
        // Pane ids compare as numbers, not text.
        assert_eq!(lead_row("%10\tten\n%9\tnine\n"), Some(("%9", "nine")));
        let target = parse_seed_listing("%8\t1\t10\t5\t0\n%2\t0\t80\t24\t42\nctl\t1\ntty\t0\n")
            .expect("target");
        assert_eq!(target.pane_id, "%2");
        assert!(!target.alternate_on);
        assert_eq!(
            (target.width, target.height, target.history_size),
            (80, 24, 42)
        );
        assert_eq!(target.control_clients, ["ctl"]);
        assert!(is_pane_id("%3") && !is_pane_id("%") && !is_pane_id("raum-x"));
    }

    #[test]
    fn lead_panes_of_a_cold_server_is_empty() {
        if Command::new("tmux").arg("-V").output().is_err() {
            return;
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mgr = TmuxManager::with_socket(format!("raum-cold-{}-{nanos}", std::process::id()));
        assert!(mgr.lead_panes().expect("cold server").is_empty());
    }

    #[test]
    fn tmux_clients_never_start_in_raums_own_directory() {
        let mgr = TmuxManager::with_socket("raum-cwd-test".to_string());
        assert_eq!(
            mgr.cmd().get_current_dir(),
            Some(std::path::Path::new(SERVER_DIR))
        );
    }

    /// A server whose start directory is deleted ignores `-c` from then on,
    /// so the server must not live in the directory raum was started from.
    #[test]
    fn the_server_does_not_live_in_raums_own_directory() {
        if Command::new("tmux").arg("-V").output().is_err() {
            return;
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mgr = TmuxManager::with_socket(format!("raum-cwd-{}-{nanos}", std::process::id()));
        let _guard = KillServerOnDrop(mgr.clone());
        let here = std::env::current_dir().expect("cwd");
        mgr.new_session("pane", &here, Some("placeholder"), None)
            .expect("new session");
        let pid = mgr
            .cmd()
            .args(["display-message", "-p", "-t", "pane", "#{pid}"])
            .output()
            .expect("tmux");
        let pid = String::from_utf8_lossy(&pid.stdout).trim().to_string();
        let Ok(out) = Command::new("lsof")
            .args(["-a", "-p", &pid, "-d", "cwd", "-Fn"])
            .output()
        else {
            return;
        };
        let listing = String::from_utf8_lossy(&out.stdout);
        let cwd = listing.lines().find_map(|line| line.strip_prefix('n'));
        assert_eq!(cwd, Some(SERVER_DIR), "lsof: {listing}");
    }

    #[test]
    fn window_style_takes_only_six_digit_hex_colors() {
        assert_eq!(
            window_style("#2F3634", "#eef1f0").as_deref(),
            Some("fg=#2f3634,bg=#eef1f0")
        );
        for (fg, bg) in [
            ("#fff", "#000000"),
            ("#2f3634", "eef1f0"),
            ("#2f3634", "#eef1f0aa"),
            ("#2f3634", "#eef1fg"),
            ("#2f3634,bg=red", "#eef1f0"),
            ("", "#eef1f0"),
        ] {
            assert_eq!(window_style(fg, bg), None, "{fg} / {bg}");
        }
    }

    /// Programs ask tmux for the default colours (OSC 10/11); it answers from
    /// the global `window-style`. Colours recorded before the server exists
    /// reach the server a new session births; later ones reach it live.
    #[test]
    fn the_theme_colors_reach_the_server_before_and_after_its_birth() {
        if Command::new("tmux").arg("-V").output().is_err() {
            return;
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mgr = TmuxManager::with_socket(format!("raum-colors-{}-{nanos}", std::process::id()));
        let _guard = KillServerOnDrop(mgr.clone());
        let window_style = || {
            let out = mgr
                .cmd()
                .args(["show-options", "-gv", "window-style"])
                .output()
                .expect("tmux");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };

        // No server yet: recorded, and the set on the cold socket is a no-op.
        assert!(mgr.set_default_colors("#2f3634", "#eef1f0"));
        mgr.apply_default_colors();
        assert!(!mgr.set_default_colors("#2f3634", "#eef1f0"), "unchanged");
        let here = std::env::current_dir().expect("cwd");
        mgr.new_session("pane", &here, Some("placeholder"), None)
            .expect("new session");
        assert_eq!(window_style(), "fg=#2f3634,bg=#eef1f0");

        assert!(mgr.set_default_colors("#fafafa", "#141418"));
        mgr.apply_default_colors();
        assert_eq!(window_style(), "fg=#fafafa,bg=#141418");

        // Not colours: the last good ones stay.
        assert!(!mgr.set_default_colors("red", "#141418"));
        mgr.apply_default_colors();
        assert_eq!(window_style(), "fg=#fafafa,bg=#141418");
    }

    /// Kills the test's server however the test ends, so a failed assertion
    /// leaves no tmux server behind.
    struct KillServerOnDrop(TmuxManager);

    impl Drop for KillServerOnDrop {
        fn drop(&mut self) {
            let _ = self.0.kill_server();
        }
    }

    /// The legacy detector drives a prompt that destroys the user's live
    /// sessions, so a false positive is expensive. These are argv strings
    /// captured verbatim from real tmux servers born each of the three ways.
    #[test]
    fn legacy_birth_argv_matches_only_the_bare_start_server_form() {
        // Pre-0.1.13 disclaimed birth — the one that needs a restart.
        assert!(is_legacy_birth_argv("tmux -L raum start-server"));
        assert!(is_legacy_birth_argv("tmux -L raum start-server\n"));
        assert!(is_legacy_birth_argv(
            "/opt/homebrew/bin/tmux -L raum-dev start-server"
        ));

        // Current disclaimed birth — already correct, must not be flagged.
        assert!(!is_legacy_birth_argv(
            "tmux -L raum start-server ; set-option -s exit-empty off"
        ));
        // Normal lazy birth via `new_session`.
        assert!(!is_legacy_birth_argv(
            "tmux -L raum start-server ; set-option -g history-limit 100000 ; \
             new-session -d -s raum-sh-1 -c /tmp"
        ));
        // A plain client, and noise, must never read as a server birth.
        assert!(!is_legacy_birth_argv("tmux -L raum attach-session -t x"));
        assert!(!is_legacy_birth_argv(""));
    }

    /// The live-server side of the same check: no server, and a normally-born
    /// server, must both answer `false`. (The positive case can't be staged —
    /// see [`is_legacy_birth_argv`].)
    #[test]
    fn a_normally_born_server_is_never_flagged_as_legacy() {
        if std::process::Command::new("tmux")
            .arg("-V")
            .output()
            .is_err()
        {
            return;
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let stamp = format!("{}-{}", std::process::id(), nanos);

        // Cold socket: nothing to flag.
        let cold = TmuxManager::with_socket(format!("raum-legacy-cold-{stamp}"));
        assert!(!cold.server_born_legacy_disclaimed());

        let normal = TmuxManager::with_socket(format!("raum-legacy-new-{stamp}"));
        let _server = KillServerOnDrop(normal.clone());
        normal
            .new_session("norm-1", std::path::Path::new("/tmp"), None, Some((80, 24)))
            .expect("new_session");
        assert!(!normal.server_born_legacy_disclaimed());
    }

    #[test]
    fn parse_sessions_handles_missing_fields() {
        let stdout = "\
sess-1\t1700000000\t200\t50
sess-partial\t1700000001\t\t
sess-namebad\t\t\t
\t\t\t
sess-only
sess-windows-crlf\t1700000002\t100\t30\r
";
        let parsed = TmuxManager::parse_sessions(stdout);
        // Five rows with a valid name; the purely-empty row is skipped.
        assert_eq!(parsed.len(), 5);
        assert_eq!(parsed[0].id, "sess-1");
        assert_eq!(parsed[0].width, 200);
        assert_eq!(parsed[0].height, 50);
        assert_eq!(parsed[1].id, "sess-partial");
        // Missing numeric fields default to 80x24.
        assert_eq!(parsed[1].width, 80);
        assert_eq!(parsed[1].height, 24);
        assert_eq!(parsed[2].id, "sess-namebad");
        assert_eq!(parsed[2].created_unix, 0);
        assert_eq!(parsed[3].id, "sess-only");
        assert_eq!(parsed[4].id, "sess-windows-crlf");
        assert_eq!(parsed[4].width, 100);
        assert_eq!(parsed[4].height, 30);
    }

    /// tmux 3.4 rewrites a non-printable byte in list output into its octal
    /// escape (`\x1f` becomes the four characters `\037`), so a format that
    /// separates fields with one parses as zero rows there while looking
    /// perfect on a 3.7 dev box. CI's macOS runner cannot catch that, so pin
    /// the invariant on the format strings themselves.
    #[test]
    fn batched_formats_separate_fields_with_a_printable_byte() {
        assert_eq!(SEP, '\t');
        for format in [
            DEAD_POLL_FORMAT,
            "#{session_name}\t#{pane_current_command}\t#{pane_current_path}\t#{pane_title}\t#{window_name}",
        ] {
            assert!(
                !format.chars().any(|c| c.is_control() && c != SEP),
                "non-printable separator would be octal-escaped by tmux 3.4: {format:?}"
            );
            assert!(format.contains(SEP), "no separator at all: {format:?}");
        }
    }

    #[test]
    fn parse_pane_context_handles_extended_fields() {
        let stdout = "node\t/tmp/raum\t⠋ raum\tnode\r\n";
        let parsed = parse_pane_context(stdout);
        assert_eq!(parsed.current_command, "node");
        assert_eq!(parsed.current_path, "/tmp/raum");
        assert_eq!(parsed.pane_title, "⠋ raum");
        assert_eq!(parsed.window_name, "node");
    }

    /// The batched dead-poll replaces a per-session `display-message`, so it
    /// has to classify the same rows the same way — a false "dead" tears the
    /// user's pane down and deletes its snapshot.
    #[test]
    fn pane_dead_probe_only_trusts_an_explicit_answer() {
        assert_eq!(parse_pane_dead_probe("0:\n"), Ok(None));
        assert_eq!(parse_pane_dead_probe("1:0\n"), Ok(Some(0)));
        assert_eq!(parse_pane_dead_probe("1:130"), Ok(Some(130)));
        assert_eq!(parse_pane_dead_probe("1:"), Ok(Some(-1)));
        // What tmux prints (exit 0) for a target that does not exist.
        assert_eq!(parse_pane_dead_probe(":\n"), Err(()));
        assert_eq!(parse_pane_dead_probe(""), Err(()));
    }

    #[test]
    fn parse_panes_dead_matches_per_session_semantics() {
        let stdout = "\
alive\t0\t
clean\t1\t0
failed\t1\t130
nostatus\t1\t
garbage\t1\tnope
crlf\t0\t\r
\t1\t0
";
        let parsed = parse_panes_dead(stdout);
        assert_eq!(parsed.get("alive"), Some(&None));
        assert_eq!(parsed.get("clean"), Some(&Some(0)));
        assert_eq!(parsed.get("failed"), Some(&Some(130)));
        // Missing / unparsable status still means dead, code unknown.
        assert_eq!(parsed.get("nostatus"), Some(&Some(-1)));
        assert_eq!(parsed.get("garbage"), Some(&Some(-1)));
        assert_eq!(parsed.get("crlf"), Some(&None));
        // A nameless row is unusable as a key, and an absent key reads as
        // "session gone" — so it must be dropped, not inserted under "".
        assert_eq!(parsed.len(), 6);
    }

    #[test]
    fn parse_pane_context_defaults_missing_fields_to_empty() {
        let parsed = parse_pane_context("/tmp/raum");
        assert_eq!(parsed.current_command, "/tmp/raum");
        assert_eq!(parsed.current_path, "");
        assert_eq!(parsed.pane_title, "");
        assert_eq!(parsed.window_name, "");
    }

    #[test]
    fn cold_socket_stderr_variants_classify_as_no_server() {
        // Every phrasing tmux uses for "no live server on this socket" — the
        // boot recovery path must treat all of these as an empty session list.
        // `server exited unexpectedly` is the race seen on slower CI runners
        // right after `kill-server`.
        assert!(is_no_server_stderr("no server running on /tmp/tmux-raum\n"));
        assert!(is_no_server_stderr(
            "error connecting to /tmp/tmux-raum (No such file or directory)\n"
        ));
        assert!(is_no_server_stderr("server exited unexpectedly\n"));
        assert!(is_no_server_stderr("lost server\n"));
        // A genuine error (e.g. a bad session name) must NOT be swallowed.
        assert!(!is_no_server_stderr("can't find session: nope\n"));
        assert!(!is_no_server_stderr(""));
    }

    /// Guards the raw `posix_spawn` FFI in [`crate::disclaim`] AND the property
    /// that makes it worth anything: the session must be hosted by *the server
    /// the disclaimed spawn birthed*.
    ///
    /// TCC responsibility isn't observable from a test, but the failure mode
    /// that silently voids it is: under tmux's default `exit-empty on` a
    /// session-less server exits as soon as the birthing client detaches, so
    /// the disclaimed server dies in the gap before `new-session` and the
    /// session lands on a second, non-disclaimed server. Every assertion below
    /// still passed in that state — sessions existed, they were just parented
    /// by the wrong server — so we pin the server PID across the gap instead.
    /// Skipped without `tmux`.
    #[test]
    fn disclaimed_birth_survives_to_host_the_first_session() {
        if std::process::Command::new("tmux")
            .arg("-V")
            .output()
            .is_err()
        {
            return;
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mgr = TmuxManager::with_socket(format!(
            "raum-disclaim-test-{}-{}",
            std::process::id(),
            nanos
        ));
        let _server = KillServerOnDrop(mgr.clone());
        // The PID tmux reports for the server currently on this socket, or
        // `None` when nothing is listening.
        let server_pid = |mgr: &TmuxManager| -> Option<String> {
            let out = mgr
                .cmd()
                .args(["display-message", "-p", "#{pid}"])
                .output()
                .ok()?;
            let pid = String::from_utf8_lossy(&out.stdout).trim().to_string();
            (out.status.success() && !pid.is_empty()).then_some(pid)
        };

        crate::disclaim::birth_server(&mgr.binary, &mgr.socket, mgr.timeouts.server)
            .expect("disclaimed birth");

        // Sleep past the window in which an `exit-empty on` server reaps
        // itself, so a regression fails deterministically rather than racing.
        std::thread::sleep(std::time::Duration::from_millis(250));
        let born = server_pid(&mgr).expect(
            "the disclaimed server must still be alive when `new-session` arrives — \
             otherwise the session is hosted by a non-disclaimed server and TCC \
             responsibility stays with raum.app",
        );

        mgr.new_session("disc-1", std::path::Path::new("/tmp"), None, Some((80, 24)))
            .expect("new_session on the disclaimed server");
        let sessions = mgr.list_sessions().expect("list on a live server");
        assert!(sessions.iter().any(|s| s.id == "disc-1"));

        assert_eq!(
            server_pid(&mgr).as_deref(),
            Some(born.as_str()),
            "the session must be hosted by the disclaimed server, not a replacement",
        );
    }
}

#[cfg(test)]
mod seed_tests {
    use super::*;

    #[test]
    fn pane_modes_parse_every_field_in_order() {
        let modes =
            parse_pane_modes("0\t12\t7\t0\t1\t1\t0\t1\t1\t1\t0\t1\t1\t0\t1\t2\t30\t120\t40\n");
        assert_eq!(
            modes,
            PaneModes {
                alternate_on: false,
                cursor_x: 12,
                cursor_y: 7,
                cursor_visible: false,
                keypad_cursor: true,
                keypad_app: true,
                wrap: false,
                origin: true,
                insert: true,
                mouse_standard: true,
                mouse_button: false,
                mouse_any: true,
                mouse_sgr: true,
                mouse_utf8: false,
                bracketed_paste: true,
                scroll_upper: 2,
                scroll_lower: 30,
                width: 120,
                height: 40,
                alternate_saved_cursor: None,
                history_size: 0,
            }
        );
        let with_history = parse_pane_modes(
            "0\t1\t2\t1\t0\t0\t1\t0\t0\t0\t0\t0\t0\t0\t0\t0\t9\t40\t10\t\t\t31337\n",
        );
        assert_eq!(with_history.history_size, 31_337);
        assert_eq!(with_history.alternate_saved_cursor, None);
    }

    /// The normal screen's cursor saved by `?1049h`; tmux prints UINT_MAX for
    /// a cursor it did not save (`?47h`, or not on the alternate screen).
    #[test]
    fn pane_modes_read_the_saved_cursor_only_when_tmux_has_one() {
        let base = "1\t0\t0\t1\t0\t0\t1\t0\t0\t0\t0\t0\t0\t0\t0\t0\t9\t40\t10";
        assert_eq!(
            parse_pane_modes(&format!("{base}\t6\t7")).alternate_saved_cursor,
            Some((6, 7))
        );
        assert_eq!(
            parse_pane_modes(&format!("{base}\t4294967295\t4294967295")).alternate_saved_cursor,
            None
        );
        // An older tmux without the format.
        assert_eq!(parse_pane_modes(base).alternate_saved_cursor, None);
    }

    #[test]
    fn alternate_seed_output_splits_at_whole_line_markers() {
        let marker = "@@raum-seed-1-2@@";
        let out = format!(
            "1\t3\t4\t1\t0\t0\t1\t0\t0\t0\t0\t0\t0\t0\t0\t0\t2\t20\t3\t5\t1\n\
             h1\nh2 @@raum-seed-1-2@@\n{marker}\nsaved1\nsaved2\n\n{marker}\nframe1\n\n\n"
        );
        let seed = parse_alternate_seed(out.as_bytes(), marker).expect("seed");
        assert!(seed.modes.alternate_on);
        assert_eq!(seed.modes.alternate_saved_cursor, Some((5, 1)));
        assert_eq!(
            String::from_utf8_lossy(&seed.content),
            "h1\nh2 @@raum-seed-1-2@@\nsaved1\nsaved2\n\n"
        );
        assert_eq!(seed.alternate.as_deref(), Some(&b"frame1\n\n\n"[..]));
        // No history captured (an empty history): the marker comes first.
        let out = format!("1\n{marker}\ns\n{marker}\nf\n");
        let seed = parse_alternate_seed(out.as_bytes(), marker).expect("seed");
        assert_eq!(seed.content, b"s\n".to_vec());
        assert_eq!(seed.alternate.as_deref(), Some(&b"f\n"[..]));
        // A marker missing: not a seed.
        assert!(parse_alternate_seed(format!("1\n{marker}\ns\n").as_bytes(), marker).is_none());
    }

    /// An older tmux expands unknown formats to nothing: those fields keep a
    /// power-on default instead of failing the whole parse.
    #[test]
    fn pane_modes_default_what_tmux_left_empty() {
        let modes = parse_pane_modes("1\t3\t4\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t80\t24");
        assert!(modes.alternate_on);
        assert_eq!((modes.cursor_x, modes.cursor_y), (3, 4));
        assert!(modes.cursor_visible && modes.wrap && !modes.bracketed_paste);
        assert_eq!((modes.width, modes.height), (80, 24));
        assert_eq!(parse_pane_modes(""), PaneModes::default());
    }

    #[test]
    fn seed_target_keeps_only_control_clients() {
        let target = parse_seed_target(
            "%7\t0\t100\t30\t512\nclient-123\t1\n/dev/ttys004\t0\nclient-456\t1\n",
        )
        .expect("target");
        assert_eq!(target.pane_id, "%7");
        assert!(!target.alternate_on);
        assert_eq!((target.width, target.height), (100, 30));
        assert_eq!(target.history_size, 512);
        assert_eq!(target.control_clients, vec!["client-123", "client-456"]);
    }

    /// `display-message -t` for a target tmux cannot resolve still prints the
    /// format, expanded against nothing.
    #[test]
    fn seed_target_without_a_pane_is_none() {
        assert_eq!(parse_seed_target("\t\t\t\n"), None);
        assert_eq!(parse_seed_target(""), None);
    }

    /// Chunk boundaries inside wrapped lines and inside colour runs that
    /// span lines: the chunked capture holds the same rows as one capture
    /// (the same lines, text and colours), and a history shorter than the
    /// chunks reach is refused rather than repeated.
    #[test]
    fn a_chunked_seed_capture_holds_the_same_rows_as_one_capture() {
        if std::process::Command::new("tmux")
            .arg("-V")
            .output()
            .is_err()
        {
            return;
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        // Killed however the test ends.
        struct Server(TmuxManager);
        impl Drop for Server {
            fn drop(&mut self) {
                let _ = self.0.kill_server();
            }
        }
        let server = Server(TmuxManager::with_socket(format!(
            "raum-chunk-test-{}-{nanos}",
            std::process::id()
        )));
        let mgr = &server.0;
        // 60 lines of 30 columns on a 20-column pane (two rows each); every
        // ninth starts red and the colour runs on over the next lines.
        let program = "sh -c 'i=1; while [ $i -le 60 ]; do \
             if [ $((i % 9)) -eq 0 ]; then printf \"\\033[31m\"; fi; \
             if [ $((i % 9)) -eq 3 ]; then printf \"\\033[0m\"; fi; \
             printf \"row %06d abcdefghijklmnopqrs\\n\" $i; i=$((i+1)); done; \
             printf \"\\033[0m\"; exec sleep 600'";
        mgr.new_session(
            "chunks",
            std::path::Path::new("/tmp"),
            Some("x"),
            Some((20, 10)),
        )
        .expect("new_session");
        mgr.respawn_with("chunks", program).expect("respawn");
        let history = 120 + 1 - 10;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let target = loop {
            let target = mgr.seed_target("chunks").expect("lookup").expect("session");
            if target.history_size >= history {
                break target;
            }
            assert!(std::time::Instant::now() < deadline, "history never filled");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        std::thread::sleep(std::time::Duration::from_millis(200));
        let pane = target.pane_id.as_str();
        let one = mgr
            .capture_seed_window_chunked(pane, 100, history, &[], 1_000)
            .expect("one capture");
        let plain = |bytes: &[u8]| {
            // The text without escapes, and the colour of every `row`.
            let text = String::from_utf8_lossy(bytes);
            let mut out = String::new();
            let mut chars = text.chars().peekable();
            let mut red = false;
            while let Some(c) = chars.next() {
                if c == '\u{1b}' && chars.peek() == Some(&']') {
                    // OSC: up to ST (ESC \) or BEL.
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                } else if c == '\u{1b}' {
                    let mut seq = String::new();
                    for c in chars.by_ref() {
                        seq.push(c);
                        if c.is_ascii_alphabetic() {
                            break;
                        }
                    }
                    if seq.ends_with('m') {
                        let params = seq.trim_start_matches('[').trim_end_matches('m');
                        if params.split(';').any(|p| p == "31") {
                            red = true;
                        } else if params.is_empty()
                            || params.split(';').any(|p| p == "0" || p == "39")
                        {
                            red = false;
                        }
                    }
                } else {
                    if c == 'r' && chars.peek() == Some(&'o') && red {
                        out.push('*');
                    }
                    out.push(c);
                }
            }
            out
        };
        for chunk in [7, 13, 50] {
            let chunked = mgr
                .capture_seed_window_chunked(pane, 100, history, &[], chunk)
                .expect("chunked");
            assert_eq!(chunked.modes, one.modes, "chunk {chunk}");
            assert_eq!(
                plain(&chunked.content),
                plain(&one.content),
                "chunk {chunk}: the same rows, text and colours"
            );
        }
        assert_eq!(one.modes.history_size, history);
        // A window past the history is the whole history, chunked or not.
        let all = mgr
            .capture_seed_window_chunked(pane, 10_000, history, &[], 7)
            .expect("all");
        assert!(plain(&all.content).starts_with("row 000001 abcdefghijklmnopqrs\n"));
        // tmux's history shorter than the lookup said (a trim at its limit):
        // refused, not repeated.
        let shrunk = mgr.capture_seed_window_chunked(pane, 200, history + 50, &[], 7);
        assert!(matches!(shrunk, Err(TmuxError::Parse(_))), "{shrunk:?}");
        // A lookup that saw fewer rows than there are at the cut (output
        // since): every row is still captured.
        let grown = mgr
            .capture_seed_window_chunked(pane, 10_000, history - 30, &[], 7)
            .expect("grown");
        assert_eq!(plain(&grown.content), plain(&all.content));
    }

    /// A private tmux server for a seed test, killed however it ends.
    struct TestServer(TmuxManager);

    impl TestServer {
        fn start(name: &str) -> Option<Self> {
            std::process::Command::new("tmux").arg("-V").output().ok()?;
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            Some(Self(TmuxManager::with_socket(format!(
                "raum-twophase-test-{name}-{}-{nanos}",
                std::process::id()
            ))))
        }

        /// The pane of a session running `program` with `history-limit`.
        fn run(&self, id: &str, program: &str, limit: u32) -> String {
            let limit = limit.to_string();
            let out = self
                .0
                .cmd()
                .args([
                    "start-server",
                    ";",
                    "set-option",
                    "-g",
                    "history-limit",
                    &limit,
                ])
                .args([
                    ";",
                    "new-session",
                    "-d",
                    "-s",
                    id,
                    "-x",
                    "40",
                    "-y",
                    "10",
                    program,
                ])
                .output()
                .expect("tmux");
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            self.0
                .seed_target(id)
                .expect("lookup")
                .expect("session")
                .pane_id
        }

        fn wait_for_history(&self, id: &str, rows: u32) -> SeedTarget {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let target = self.0.seed_target(id).expect("lookup").expect("session");
                if target.history_size >= rows {
                    return target;
                }
                assert!(std::time::Instant::now() < deadline, "history never filled");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            let _ = self.0.kill_server();
        }
    }

    #[test]
    fn pending_capture_decodes_tmux_octal_form() {
        assert_eq!(decode_capture_octal(b"\\033[3\n"), b"\x1b[3".to_vec());
        assert_eq!(decode_capture_octal(b"\n"), Vec::<u8>::new());
        assert_eq!(decode_capture_octal(b""), Vec::<u8>::new());
        // A backslash (as `\134` or `\\`), é as two octal bytes, plain
        // text, a lone trailing backslash.
        assert_eq!(
            decode_capture_octal(b"\\033]0;a\\134b\\\\c\\303\\251 plain\\\n"),
            "\x1b]0;a\\b\\c\u{e9} plain\\".as_bytes().to_vec()
        );
        let mut out = b"modes\nrow\n@@m@@\n\\033]0;ti\n".to_vec();
        assert_eq!(take_pending(&mut out, "@@m@@"), Some(b"\x1b]0;ti".to_vec()));
        assert_eq!(out, b"modes\nrow\n");
        // Only a whole marker line counts; none is `None`, `out` untouched.
        let mut out = b"x@@m@@\nrow\n".to_vec();
        assert_eq!(take_pending(&mut out, "@@m@@"), None);
        assert_eq!(out, b"x@@m@@\nrow\n");
        // Behind a chunked capture's own markers: only the pending part goes.
        let mut out = b"modes\n@@c@@\nprobe\n@@c@@\nchunk\n@@p@@\n\\033[3\n".to_vec();
        assert_eq!(take_pending(&mut out, "@@p@@"), Some(b"\x1b[3".to_vec()));
        assert_eq!(out, b"modes\n@@c@@\nprobe\n@@c@@\nchunk\n");
        // An empty pending is the bare line break.
        let mut out = b"modes\n@@p@@\n\n".to_vec();
        assert_eq!(take_pending(&mut out, "@@p@@"), Some(Vec::new()));
    }

    /// A program that stopped mid escape sequence: every seed capture
    /// carries the bytes tmux holds back, decoded, and nothing else
    /// changes in what it captured.
    #[test]
    fn every_seed_capture_carries_the_pending_bytes() {
        let Some(server) = TestServer::start("pending") else {
            return;
        };
        let pane = server.run(
            "pending",
            "seq 1 60; printf 'RAUM_SEEN\\n'; printf 'tail\\033[3'; sleep 30",
            1000,
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let seed = server.0.capture_seed(&pane, 100, &[]).expect("seed");
            if seed.pending == b"\x1b[3" {
                let text = String::from_utf8_lossy(&seed.content);
                assert!(
                    text.contains("RAUM_SEEN") && text.contains("tail"),
                    "{text:?}"
                );
                assert!(!text.contains("@@raum-seed"), "marker leaked: {text:?}");
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "pending never seen: {:?}",
                seed.pending
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let target = server
            .0
            .seed_target("pending")
            .expect("lookup")
            .expect("session");
        let window = server
            .0
            .capture_seed_window(&pane, 100, target.history_size, &[])
            .expect("window");
        assert_eq!(window.pending, b"\x1b[3");
        // Chunked (the history in several captures with markers of its own).
        let chunked = server
            .0
            .capture_seed_window_chunked(&pane, 100, target.history_size, &[], 10)
            .expect("chunked");
        assert_eq!(chunked.pending, b"\x1b[3");
        // The same rows; the join adds its escape-state resets at the seams.
        let seamless =
            String::from_utf8_lossy(&chunked.content).replace("\x1b[0m\x1b]8;;\x1b\\", "");
        assert_eq!(seamless, String::from_utf8_lossy(&window.content));
        assert!(String::from_utf8_lossy(&window.content).contains("RAUM_SEEN"));
        let alternate = server
            .0
            .capture_seed_alternate(&pane, 100, target.history_size, &[])
            .expect("alternate");
        assert_eq!(alternate.pending, b"\x1b[3");

        // Nothing pending: empty.
        let calm = server.run("calm", "printf 'calm\\n'; sleep 30", 1000);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let seed = server.0.capture_seed(&calm, 100, &[]).expect("seed");
        assert!(seed.pending.is_empty(), "{:?}", seed.pending);
    }

    /// The `nNNNNNNN` row numbers in a capture.
    fn numbers(bytes: &[u8]) -> Vec<u32> {
        String::from_utf8_lossy(bytes)
            .split('n')
            .filter_map(|rest| {
                let digits: String = rest.chars().take(7).collect();
                (digits.len() == 7 && digits.chars().all(|c| c.is_ascii_digit()))
                    .then(|| digits.parse().ok())
                    .flatten()
            })
            .collect()
    }

    /// The two phases of a deep seed while output never stops: the head in
    /// small chunks before, the rest after, rows numbered as printed — every
    /// row exactly once, in order, whatever arrived between the phases.
    #[test]
    fn a_two_phase_capture_holds_every_row_once_while_output_flows() {
        let Some(server) = TestServer::start("flow") else {
            return;
        };
        let pane = server.run(
            "flow",
            "sh -c 'i=0; while [ $i -lt 700 ]; do i=$((i+1)); printf \"n%07d\\n\" $i; done; \
             while :; do i=$((i+1)); printf \"n%07d\\n\" $i; sleep 0.002; done'",
            100_000,
        );
        server.wait_for_history("flow", 690);
        if !server.0.capture_takes_row_formats(&pane) {
            eprintln!("two-phase test: this tmux does not expand row formats, skipping");
            return;
        }
        for round in 0..3 {
            let target = server
                .0
                .seed_target("flow")
                .expect("lookup")
                .expect("session");
            let head = server
                .0
                .capture_seed_head_chunked(&pane, 500, 60, target.history_size, 40, 37)
                .expect("head")
                .expect("a head");
            assert_eq!(head.end - head.start, 440, "round {round}");
            std::thread::sleep(std::time::Duration::from_millis(60));
            let seed = server
                .0
                .capture_seed_after(&pane, &head, &[])
                .expect("after");
            let rows = numbers(&[&head.content[..], &seed.content].concat());
            assert!(rows.len() >= 500, "round {round}: {}", rows.len());
            assert!(
                rows.windows(2).all(|w| w[1] == w[0] + 1),
                "round {round}: every row once, in order"
            );
            assert!(seed.modes.history_size >= target.history_size);
        }
    }

    /// Between the phases tmux trims its history at the limit (it drops a
    /// tenth at once, shifting every absolute row), or the pane is resized:
    /// the second phase refuses, so the seed is taken again in one phase.
    #[test]
    fn a_trim_or_a_resize_between_the_phases_is_refused() {
        let Some(server) = TestServer::start("trim") else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let go = dir.path().join("go");
        let pane = server.run(
            "trim",
            &format!(
                "sh -c 'i=0; while [ $i -lt 400 ]; do i=$((i+1)); printf \"n%07d\\n\" $i; done; \
                 while [ ! -e {go} ]; do sleep 0.02; done; \
                 while [ $i -lt 600 ]; do i=$((i+1)); printf \"n%07d\\n\" $i; done; exec sleep 60'",
                go = go.display()
            ),
            300,
        );
        server.wait_for_history("trim", 250);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let target = server
            .0
            .seed_target("trim")
            .expect("lookup")
            .expect("session");
        if !server.0.capture_takes_row_formats(&pane) {
            return;
        }
        let head = server
            .0
            .capture_seed_head_chunked(&pane, 200, 40, target.history_size, 40, 50)
            .expect("head")
            .expect("a head");
        // 200 more rows: the 300-row history is trimmed by 30 at a time.
        std::fs::write(&go, b"").expect("go");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !server
            .0
            .capture_visible_text("trim")
            .is_ok_and(|t| t.contains("n0000600"))
        {
            assert!(std::time::Instant::now() < deadline, "no more output");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let after = server.0.capture_seed_after(&pane, &head, &[]);
        assert!(matches!(after, Err(TmuxError::Parse(_))), "{after:?}");

        // Quiet now; a resize between the phases.
        let target = server
            .0
            .seed_target("trim")
            .expect("lookup")
            .expect("session");
        let head = server
            .0
            .capture_seed_head_chunked(&pane, 200, 40, target.history_size, 40, 50)
            .expect("head")
            .expect("a head");
        server.0.resize("trim", 30, 10).expect("resize");
        let after = server.0.capture_seed_after(&pane, &head, &[]);
        assert!(matches!(after, Err(TmuxError::Parse(_))), "{after:?}");
        // A head taken at a width the pane no longer has is no head.
        let target = server
            .0
            .seed_target("trim")
            .expect("lookup")
            .expect("session");
        assert!(
            server
                .0
                .capture_seed_head_chunked(&pane, 200, 40, target.history_size, 40, 50)
                .expect("head")
                .is_none()
        );
    }

    /// A program printing `fill` (a shell snippet using `$i`) 400 times,
    /// then — once `go` exists — 60 more times, then waiting.
    fn fill_then_more(fill: &str, go: &std::path::Path) -> String {
        format!(
            "sh -c 'i=0; while [ $i -lt 400 ]; do i=$((i+1)); {fill}; done; \
             while [ ! -e {go} ]; do sleep 0.02; done; \
             while [ $i -lt 460 ]; do i=$((i+1)); {fill}; done; exec sleep 60'",
            go = go.display()
        )
    }

    /// Wait until the pane shows `text` and its history stopped changing.
    fn wait_quiet_showing(server: &TestServer, id: &str, text: &str) -> SeedTarget {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !server
            .0
            .capture_visible_text(id)
            .is_ok_and(|t| t.contains(text))
        {
            assert!(
                std::time::Instant::now() < deadline,
                "never showed {text:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        server.0.seed_target(id).expect("lookup").expect("session")
    }

    /// Two trims between the phases, refilled so the size is what it was,
    /// over rows that all read the same (blank lines, a repeated progress
    /// line): the size and a plain seam would both pass. Refused.
    #[test]
    fn a_trim_refilled_over_identical_rows_is_refused() {
        let Some(server) = TestServer::start("uniform") else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let go = dir.path().join("go");
        let pane = server.run("uniform", &fill_then_more("echo same", &go), 300);
        let target = wait_quiet_showing(&server, "uniform", "same");
        if !server.0.capture_takes_row_formats(&pane) {
            return;
        }
        let head = server
            .0
            .capture_seed_head_chunked(&pane, 200, 40, target.history_size, 40, 50)
            .expect("head")
            .expect("a head");
        std::fs::write(&go, b"").expect("go");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let after = server.0.capture_seed_after(&pane, &head, &[]);
        // The size is no lower than the head saw: a size check alone passes.
        let now = server
            .0
            .seed_target(&pane)
            .expect("lookup")
            .expect("session");
        assert!(now.history_size >= head.history_size);
        assert!(
            matches!(&after, Err(TmuxError::Parse(why)) if why.contains("a trim step earlier")),
            "{after:?}"
        );
    }

    /// Rows that repeat with exactly a trim's step: after two trims every
    /// seam reads the same where it was found and a step earlier, so its
    /// place cannot be told. Refused.
    #[test]
    fn a_trim_over_rows_repeating_with_its_step_is_refused() {
        let Some(server) = TestServer::start("periodic") else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let go = dir.path().join("go");
        let pane = server.run(
            "periodic",
            &fill_then_more("printf \"p%02d\\n\" $((i % 30))", &go),
            300,
        );
        let target = wait_quiet_showing(&server, "periodic", "p");
        if !server.0.capture_takes_row_formats(&pane) {
            return;
        }
        let head = server
            .0
            .capture_seed_head_chunked(&pane, 200, 40, target.history_size, 40, 50)
            .expect("head")
            .expect("a head");
        std::fs::write(&go, b"").expect("go");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let after = server.0.capture_seed_after(&pane, &head, &[]);
        // The size is no lower than the head saw: a size check alone passes.
        let now = server
            .0
            .seed_target(&pane)
            .expect("lookup")
            .expect("session");
        assert!(now.history_size >= head.history_size);
        assert!(
            matches!(&after, Err(TmuxError::Parse(why)) if why.contains("a trim step earlier")),
            "{after:?}"
        );
    }

    /// `clear-history` between the phases, then more output than the
    /// history held: the size is back, the rows are not. Refused.
    #[test]
    fn a_clear_history_between_the_phases_is_refused() {
        let Some(server) = TestServer::start("clear") else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let go = dir.path().join("go");
        let pane = server.run(
            "clear",
            &format!(
                "sh -c 'i=0; while [ $i -lt 400 ]; do i=$((i+1)); printf \"n%07d\\n\" $i; done; \
                 while [ ! -e {go} ]; do sleep 0.02; done; \
                 while [ $i -lt 1000 ]; do i=$((i+1)); printf \"n%07d\\n\" $i; done; \
                 exec sleep 60'",
                go = go.display()
            ),
            100_000,
        );
        let target = wait_quiet_showing(&server, "clear", "n0000400");
        if !server.0.capture_takes_row_formats(&pane) {
            return;
        }
        let head = server
            .0
            .capture_seed_head_chunked(&pane, 300, 40, target.history_size, 40, 50)
            .expect("head")
            .expect("a head");
        let out = server
            .0
            .cmd()
            .args(["clear-history", "-t", &pane])
            .output()
            .expect("clear-history");
        assert!(out.status.success());
        std::fs::write(&go, b"").expect("go");
        let refilled = wait_quiet_showing(&server, "clear", "n0001000");
        assert!(
            refilled.history_size >= target.history_size,
            "refilled past it"
        );
        let after = server.0.capture_seed_after(&pane, &head, &[]);
        // The size is no lower than the head saw: a size check alone passes.
        let now = server
            .0
            .seed_target(&pane)
            .expect("lookup")
            .expect("session");
        assert!(now.history_size >= head.history_size);
        assert!(
            matches!(&after, Err(TmuxError::Parse(why)) if why.contains("a seam moved")),
            "{after:?}"
        );
    }

    /// At the history limit (where trims happen) with nothing moving between
    /// the phases, two phases still work: every row once.
    #[test]
    fn two_phases_work_at_the_history_limit_when_nothing_moved() {
        let Some(server) = TestServer::start("limit") else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let go = dir.path().join("never");
        let pane = server.run("limit", &fill_then_more("printf \"n%07d\\n\" $i", &go), 300);
        let target = wait_quiet_showing(&server, "limit", "n0000400");
        assert!(target.history_size >= 270, "{}", target.history_size);
        if !server.0.capture_takes_row_formats(&pane) {
            return;
        }
        let head = server
            .0
            .capture_seed_head_chunked(&pane, 200, 40, target.history_size, 40, 50)
            .expect("head")
            .expect("a head");
        let after = server
            .0
            .capture_seed_after(&pane, &head, &[])
            .expect("after");
        let rows = numbers(&[&head.content[..], &after.content].concat());
        assert!(rows.len() >= 200, "{}", rows.len());
        assert!(rows.windows(2).all(|w| w[1] == w[0] + 1), "every row once");
        assert_eq!(rows.last(), Some(&400));
    }

    #[test]
    fn rows_that_repeat_one_line_prove_no_place() {
        assert!(repeats_one_line(b"same\nsame\nsame\n"));
        assert!(repeats_one_line(b"\n\n\n"));
        assert!(!repeats_one_line(b"a\nb\na\n"));
    }

    /// Lines wider than the pane cut by the head's chunk boundaries and by
    /// the seam to the rest come out whole, as one capture prints them.
    #[test]
    fn a_two_phase_capture_keeps_wrapped_lines_whole() {
        let Some(server) = TestServer::start("wrap") else {
            return;
        };
        let pane = server.run(
            "wrap",
            "sh -c 'i=0; while [ $i -lt 150 ]; do i=$((i+1)); \
             printf \"n%07d abcdefghijklmnopqrstuvwxyz0123456789\\n\" $i; done; exec sleep 60'",
            100_000,
        );
        // 45 columns on a 40-column pane: two rows each.
        let target = server.wait_for_history("wrap", 291);
        std::thread::sleep(std::time::Duration::from_millis(200));
        if !server.0.capture_takes_row_formats(&pane) {
            return;
        }
        let one = server
            .0
            .capture_seed_window(&pane, 251, target.history_size, &[])
            .expect("one phase");
        let head = server
            .0
            .capture_seed_head_chunked(&pane, 251, 41, target.history_size, 40, 23)
            .expect("head")
            .expect("a head");
        let two = server
            .0
            .capture_seed_after(&pane, &head, &[])
            .expect("after");
        let two = [&head.content[..], &two.content].concat();
        let lines = |bytes: &[u8]| {
            String::from_utf8_lossy(bytes)
                .replace("\x1b[0m\x1b]8;;\x1b\\", "")
                .lines()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(lines(&two), lines(&one.content));
        // Whole lines after the first (the window may start inside one).
        let whole = lines(&two);
        assert!(
            whole[1..]
                .iter()
                .filter(|l| !l.is_empty())
                .all(|l| l.len() == 45 && l.starts_with('n')),
            "{whole:?}"
        );
    }

    #[test]
    fn replayable_rows_join_with_crlf_and_end_in_a_reset() {
        assert_eq!(
            replayable_rows(b"one\ntwo\n\n".to_vec()),
            b"one\r\ntwo\r\n\x1b[0m".to_vec()
        );
        assert_eq!(replayable_rows(b"solo".to_vec()), b"solo\x1b[0m".to_vec());
        assert!(replayable_rows(Vec::new()).is_empty());
    }
}
