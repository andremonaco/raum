//! Every tmux client call raum makes runs through [`output_within`]: the
//! command gets a budget, and a call still running when it runs out is
//! killed and answered with [`TmuxError::Timeout`]. A tmux server that stops
//! answering (wedged, swapping, suspended under a debugger) then costs the
//! caller that budget, never a thread for good, and never a lock a close or
//! a quit waits on.
//!
//! A timeout says nothing about the session: it may be alive and well.
//! Callers that would kill, forget or respawn on an error check
//! [`TmuxError::is_timeout`] first and surface the failure instead.
//!
//! The control-mode client (`control.rs`) is a stream, not a call; its reads
//! keep their own liveness handling, its attach is bounded separately
//! ([`TMUX_ATTACH_TIMEOUT`]), and its writes (keys, resizes) are bounded by
//! [`TMUX_CALL_TIMEOUT`] (`write_all_before`).

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use crate::fdio;
use crate::manager::TmuxError;

/// Queries, options, keys, resizes, kills: a tmux round trip takes a few
/// milliseconds.
pub const TMUX_CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// Calls that may birth or tear down the server (`new-session` on a cold
/// socket, `start-server`, `kill-server`): process start-up on a loaded
/// machine.
pub const TMUX_SERVER_TIMEOUT: Duration = Duration::from_secs(15);

/// Captures of up to [`TMUX_CAPTURE_ROWS`] history rows (a terminal's first
/// seed, a reboot snapshot, one chunk of a deep seed, the text tail search
/// reads, a paste): measured ~75 ms for 10 000 rows of agent output under
/// the seed's cut (`native/PLAN.md`, contract 8, "Cost").
pub const TMUX_CAPTURE_TIMEOUT: Duration = Duration::from_secs(20);

/// Captures of more rows, up to tmux's whole history (100 000 rows): a
/// one-phase deep seed measured ~0.7 s, escape-dense output two to three
/// times that; this leaves room for a slow or loaded machine.
pub const TMUX_DEEP_CAPTURE_TIMEOUT: Duration = Duration::from_secs(60);

/// The most history rows [`TMUX_CAPTURE_TIMEOUT`] covers.
pub const TMUX_CAPTURE_ROWS: u32 = 10_000;

/// How long a new control-mode client may take to finish its attach (the
/// greeting, the pane metadata and the first capture; normally
/// milliseconds) before it is killed (`control::attach_via_control`).
pub const TMUX_ATTACH_TIMEOUT: Duration = Duration::from_secs(15);

/// The budgets one [`crate::TmuxManager`] gives its tmux calls: the
/// constants above by default; tests shrink them
/// ([`crate::TmuxManager::with_timeouts`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TmuxTimeouts {
    /// [`TMUX_CALL_TIMEOUT`].
    pub call: Duration,
    /// [`TMUX_SERVER_TIMEOUT`].
    pub server: Duration,
    /// [`TMUX_CAPTURE_TIMEOUT`].
    pub capture: Duration,
    /// [`TMUX_DEEP_CAPTURE_TIMEOUT`].
    pub deep_capture: Duration,
    /// [`TMUX_ATTACH_TIMEOUT`].
    pub attach: Duration,
}

impl Default for TmuxTimeouts {
    fn default() -> Self {
        Self {
            call: TMUX_CALL_TIMEOUT,
            server: TMUX_SERVER_TIMEOUT,
            capture: TMUX_CAPTURE_TIMEOUT,
            deep_capture: TMUX_DEEP_CAPTURE_TIMEOUT,
            attach: TMUX_ATTACH_TIMEOUT,
        }
    }
}

impl TmuxTimeouts {
    /// The budget of a capture of `rows` history rows (`None`: the whole
    /// history).
    #[must_use]
    pub fn capture_for(&self, rows: Option<u32>) -> Duration {
        match rows {
            Some(rows) if rows <= TMUX_CAPTURE_ROWS => self.capture,
            _ => self.deep_capture,
        }
    }
}

/// [`output_within`] as a method, for command chains:
/// `self.cmd().args([…]).output_within(TMUX_CALL_TIMEOUT)?`.
pub trait OutputWithin {
    /// See [`output_within`]; no stdin.
    fn output_within(&mut self, budget: Duration) -> Result<Output, TmuxError>;
}

impl OutputWithin for Command {
    fn output_within(&mut self, budget: Duration) -> Result<Output, TmuxError> {
        output_within(self, budget, None)
    }
}

/// Run `cmd` to completion within `budget` and collect its output, as
/// `Command::output` does; `input`, if any, is written to its stdin. Past
/// the budget the child is killed and reaped, and the answer is
/// [`TmuxError::Timeout`]. The child's pipes are non-blocking and driven by
/// `poll(2)` on the calling thread (no helper threads): stdout and stderr
/// are drained as they fill, so a chatty child cannot block on a full pipe,
/// and a child that never reads its stdin cannot hold the caller.
pub fn output_within(
    cmd: &mut Command,
    budget: Duration,
    input: Option<&[u8]>,
) -> Result<Output, TmuxError> {
    let deadline = Instant::now() + budget;
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = cmd.spawn()?;
    match drive(&mut child, input, deadline) {
        Ok(Some((stdout, stderr))) => {
            // Both pipes are closed: the child has exited, or is about to.
            loop {
                if let Some(status) = child.try_wait()? {
                    return Ok(Output {
                        status,
                        stdout,
                        stderr,
                    });
                }
                if Instant::now() >= deadline {
                    return Err(expire(&mut child, cmd, budget));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        Ok(None) => Err(expire(&mut child, cmd, budget)),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(error.into())
        }
    }
}

/// Feed `input` to the child's stdin and read its stdout and stderr to
/// their ends, all non-blocking under one `poll` loop. `Ok(None)`: the
/// deadline passed first.
fn drive(
    child: &mut Child,
    input: Option<&[u8]>,
    deadline: Instant,
) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let mut stdin = child.stdin.take();
    for fd in [
        stdout.as_ref().map(AsRawFd::as_raw_fd),
        stderr.as_ref().map(AsRawFd::as_raw_fd),
        stdin.as_ref().map(AsRawFd::as_raw_fd),
    ]
    .into_iter()
    .flatten()
    {
        fdio::set_nonblocking(fd)?;
    }
    let mut pending = input.unwrap_or_default();
    if pending.is_empty() {
        stdin = None; // close it now: EOF
    }
    let (mut out, mut err) = (Vec::new(), Vec::new());
    while stdout.is_some() || stderr.is_some() || stdin.is_some() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        let mut watches = Vec::with_capacity(3);
        if let Some(pipe) = &stdout {
            watches.push(fdio::Watch::readable(pipe.as_raw_fd()));
        }
        if let Some(pipe) = &stderr {
            watches.push(fdio::Watch::readable(pipe.as_raw_fd()));
        }
        if let Some(pipe) = &stdin {
            watches.push(fdio::Watch::writable(pipe.as_raw_fd()));
        }
        if !fdio::poll(&mut watches, remaining)? {
            continue;
        }
        let mut fired = watches.iter().map(|w| w.fired());
        if stdout.is_some() && fired.next() == Some(true) && drain(stdout.as_mut(), &mut out)? {
            stdout = None;
        }
        if stderr.is_some() && fired.next() == Some(true) && drain(stderr.as_mut(), &mut err)? {
            stderr = None;
        }
        if let Some(pipe) = stdin.as_mut()
            && fired.next() == Some(true)
        {
            match pipe.write(pending) {
                Ok(written) => pending = &pending[written..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                // The child closed its stdin: it reads no more.
                Err(_) => pending = &[],
            }
            if pending.is_empty() {
                stdin = None;
            }
        }
    }
    Ok(Some((out, err)))
}

/// Read what a non-blocking pipe holds into `into`. True at its end (EOF or
/// a read error: either way nothing more will come).
fn drain(pipe: Option<&mut impl Read>, into: &mut Vec<u8>) -> io::Result<bool> {
    let Some(pipe) = pipe else { return Ok(true) };
    let mut buf = [0_u8; 16 * 1024];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => return Ok(true),
            Ok(n) => into.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Ok(true),
        }
    }
}

/// Write all of `bytes` to a non-blocking pipe before `deadline`, waiting
/// for room with `poll`. `ErrorKind::TimedOut` when the reader did not take
/// them in time (some may have been written).
pub(crate) fn write_all_before(
    pipe: &mut (impl Write + AsRawFd),
    mut bytes: &[u8],
    deadline: Instant,
) -> io::Result<()> {
    while !bytes.is_empty() {
        match pipe.write(bytes) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::from(io::ErrorKind::TimedOut));
                }
                fdio::poll(&mut [fdio::Watch::writable(pipe.as_raw_fd())], remaining)?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Kill and reap a child that ran out of time; the error that says so.
fn expire(child: &mut Child, cmd: &Command, budget: Duration) -> TmuxError {
    let _ = child.kill();
    let _ = child.wait();
    let command = describe(cmd);
    tracing::warn!(%command, ?budget, "tmux call timed out; killed it");
    TmuxError::Timeout {
        command,
        after: budget,
    }
}

/// The command without the socket arguments, shortened for a log line.
fn describe(cmd: &Command) -> String {
    let mut args = cmd.get_args().map(|a| a.to_string_lossy()).peekable();
    if args.peek().is_some_and(|a| a == "-L") {
        args.next();
        args.next();
    }
    let mut text = args.collect::<Vec<_>>().join(" ");
    if text.len() > 120 {
        let mut cut = 120;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[test]
    fn a_quick_call_returns_its_output() {
        let out = output_within(
            &mut sh("printf out; printf err >&2; exit 3"),
            Duration::from_secs(5),
            None,
        )
        .expect("ran");
        assert_eq!(out.stdout, b"out");
        assert_eq!(out.stderr, b"err");
        assert_eq!(out.status.code(), Some(3));
    }

    #[test]
    fn input_reaches_stdin() {
        let out =
            output_within(&mut sh("cat"), Duration::from_secs(5), Some(b"payload")).expect("ran");
        assert_eq!(out.stdout, b"payload");
    }

    #[test]
    fn a_hung_call_is_killed_at_its_budget() {
        let started = Instant::now();
        let error = output_within(&mut sh("sleep 30"), Duration::from_millis(200), None)
            .expect_err("timed out");
        assert!(error.is_timeout(), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "killed, not waited out"
        );
        assert!(error.to_string().contains("sleep 30"), "{error}");
    }

    /// Output that fills the pipes does not stall the call.
    #[test]
    fn a_large_output_is_read_while_the_budget_runs() {
        let out = output_within(
            &mut sh("head -c 1000000 /dev/zero; head -c 200000 /dev/zero >&2"),
            Duration::from_secs(10),
            None,
        )
        .expect("ran");
        assert_eq!(out.stdout.len(), 1_000_000);
        assert_eq!(out.stderr.len(), 200_000);
    }

    #[test]
    fn the_socket_is_left_out_of_the_description() {
        let mut cmd = Command::new("tmux");
        cmd.args(["-L", "raum", "capture-pane", "-p", "-t", "raum-x"]);
        assert_eq!(describe(&cmd), "capture-pane -p -t raum-x");
    }

    #[test]
    fn captures_get_the_budget_of_their_depth() {
        let t = TmuxTimeouts::default();
        assert_eq!(t.capture_for(Some(0)), TMUX_CAPTURE_TIMEOUT);
        assert_eq!(t.capture_for(Some(10_000)), TMUX_CAPTURE_TIMEOUT);
        assert_eq!(t.capture_for(Some(10_001)), TMUX_DEEP_CAPTURE_TIMEOUT);
        assert_eq!(t.capture_for(None), TMUX_DEEP_CAPTURE_TIMEOUT);
    }
}
