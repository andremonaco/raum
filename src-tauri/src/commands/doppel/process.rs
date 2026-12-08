//! Child processes doppel starts — headless harness runs, probes, custom
//! watches, audits — each in a process group of its own, so that stopping
//! one stops everything it started. A harness killed alone leaves the
//! tools it launched (a search, a test run, an MCP server) running.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};

/// Start `cmd` as the leader of a new process group. Use [`GroupKill`] on
/// the child it returns.
pub(super) fn in_own_group(cmd: &mut Command) -> &mut Command {
    cmd.process_group(0).kill_on_drop(true)
}

/// The process groups doppel has running right now, so that quitting raum
/// can kill them all at once ([`kill_all_groups`]) without waiting for the
/// task that owns each one to be polled again: a quitting process does not
/// drop its tasks, and an investigation would otherwise outlive raum.
#[derive(Debug, Default)]
pub(super) struct Groups {
    live: Mutex<HashSet<i32>>,
    /// Set once raum quits: a group started from then on is killed at once.
    exiting: AtomicBool,
}

impl Groups {
    fn live(&self) -> MutexGuard<'_, HashSet<i32>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, pgid: i32) {
        self.live().insert(pgid);
        // Started after the quit looked: it would outlive raum.
        if self.exiting.load(Ordering::SeqCst) {
            kill_group(pgid);
        }
    }

    fn remove(&self, pgid: i32) {
        self.live().remove(&pgid);
    }

    /// Kill every live group, synchronously. They stay listed until their
    /// own guard lets go, so nothing signals them again later.
    pub(super) fn kill_all(&self) -> usize {
        self.exiting.store(true, Ordering::SeqCst);
        let pgids: Vec<i32> = self.live().iter().copied().collect();
        for pgid in &pgids {
            kill_group(*pgid);
        }
        pgids.len()
    }
}

/// The app's one list of doppel's live groups.
fn groups() -> &'static Groups {
    static GROUPS: OnceLock<Groups> = OnceLock::new();
    GROUPS.get_or_init(Groups::default)
}

/// raum is quitting: kill every process group doppel started that is still
/// running, and any started from now on. Returns how many were killed.
pub(super) fn kill_all_groups() -> usize {
    groups().kill_all()
}

/// Kills a child's whole process group when dropped — a timeout, a
/// cancelled run, an early return — unless [`GroupKill::disarm`]ed after
/// the child was reaped. The child must have been started with
/// [`in_own_group`], so its pid is the group id. Listed in [`Groups`] while
/// armed.
#[derive(Debug)]
pub(super) struct GroupKill {
    pgid: Option<i32>,
    groups: &'static Groups,
}

impl GroupKill {
    pub(super) fn new(child: &Child) -> Self {
        Self::listed_in(child, groups())
    }

    fn listed_in(child: &Child, groups: &'static Groups) -> Self {
        let pgid = child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .filter(|pid| *pid > 1);
        if let Some(pgid) = pgid {
            groups.add(pgid);
        }
        Self { pgid, groups }
    }

    /// Kill the group now (output cap reached). Idempotent.
    pub(super) fn kill_now(&self) {
        if let Some(pgid) = self.pgid {
            kill_group(pgid);
        }
    }

    /// The child exited on its own and was reaped: nothing to kill. (A
    /// group whose members are all gone may have its id reused, so it is
    /// never signalled after that.)
    pub(super) fn disarm(&mut self) {
        if let Some(pgid) = self.pgid.take() {
            self.groups.remove(pgid);
        }
    }
}

impl Drop for GroupKill {
    fn drop(&mut self) {
        if let Some(pgid) = self.pgid.take() {
            kill_group(pgid);
            self.groups.remove(pgid);
        }
    }
}

fn kill_group(pgid: i32) {
    // SAFETY: `killpg` takes two integers and only sends a signal; no
    // memory is shared with the callee. `pgid` is the id of a group this
    // process created and has not yet reaped the leader of.
    #[allow(unsafe_code)]
    let _ = unsafe { libc::killpg(pgid, libc::SIGKILL) };
}

/// Read at most `cap` bytes of `reader`. When there is more, the group is
/// killed at once — whatever is still writing stops — and the prefix is
/// returned with `true`.
pub(super) async fn read_capped<R: AsyncRead + Unpin>(
    reader: Option<R>,
    cap: usize,
    group: &GroupKill,
) -> (Vec<u8>, bool) {
    let Some(mut reader) = reader else {
        return (Vec::new(), false);
    };
    let mut buf = Vec::with_capacity(cap.min(16 * 1024));
    // On the heap: an array here would sit in every future awaiting this.
    let mut chunk = vec![0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => return (buf, false),
            Ok(n) => {
                let room = cap - buf.len();
                if n > room {
                    buf.extend_from_slice(&chunk[..room]);
                    group.kill_now();
                    return (buf, true);
                }
                buf.extend_from_slice(&chunk[..n]);
            }
        }
    }
}

/// Whether a process with this pid is alive (tests).
#[cfg(test)]
pub(super) fn alive(pid: i32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Wait up to two seconds for `pid` to be gone (tests).
#[cfg(test)]
pub(super) fn gone_soon(pid: i32) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    #[tokio::test]
    async fn dropping_the_guard_kills_what_the_child_started() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(format!("sleep 60 & echo $! > {}; wait", pidfile.display()))
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        let child = in_own_group(&mut cmd).spawn().unwrap();
        let guard = GroupKill::new(&child);
        let pid = loop {
            if let Some(pid) = std::fs::read_to_string(&pidfile)
                .ok()
                .and_then(|s| s.trim().parse::<i32>().ok())
            {
                break pid;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        assert!(alive(pid));
        drop(guard);
        drop(child);
        assert!(gone_soon(pid), "the grandchild outlived its group");
    }

    /// A child that starts a grandchild, and the grandchild's pid.
    async fn sleeper(dir: &std::path::Path, name: &str) -> (Child, i32) {
        let pidfile = dir.join(name);
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(format!("sleep 60 & echo $! > {}; wait", pidfile.display()))
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        let child = in_own_group(&mut cmd).spawn().unwrap();
        loop {
            if let Some(pid) = std::fs::read_to_string(&pidfile)
                .ok()
                .and_then(|s| s.trim().parse::<i32>().ok())
            {
                return (child, pid);
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn shutdown_kills_live_groups() {
        // A list of its own: the app's one is shared by every test here.
        let groups: &'static Groups = Box::leak(Box::default());
        let dir = tempfile::tempdir().unwrap();
        let (one, first) = sleeper(dir.path(), "one").await;
        let (two, second) = sleeper(dir.path(), "two").await;
        let _first = GroupKill::listed_in(&one, groups);
        let mut done = GroupKill::listed_in(&two, groups);
        assert_eq!(groups.live().len(), 2);
        // One finished on its own and was reaped: it is no longer listed,
        // and quitting never signals its id.
        done.disarm();
        assert_eq!(groups.live().len(), 1);
        // The guards are still held, as in a task the quitting runtime
        // never polls again.
        assert_eq!(groups.kill_all(), 1);
        assert!(gone_soon(first), "the investigation outlived raum");
        assert!(alive(second), "a group that was not listed was killed");
        // A run started after the quit is killed at once.
        let (three, late) = sleeper(dir.path(), "three").await;
        let _late = GroupKill::listed_in(&three, groups);
        assert!(
            gone_soon(late),
            "a run started while quitting outlived raum"
        );
        // Clean up the group the test left running.
        let pgid = i32::try_from(two.id().unwrap()).unwrap();
        drop(done);
        drop(two);
        kill_group(pgid);
        assert!(gone_soon(second));
    }

    #[tokio::test]
    async fn a_capped_read_stops_an_endless_writer() {
        let mut cmd = Command::new("yes");
        cmd.stdin(Stdio::null()).stdout(Stdio::piped());
        let mut child = in_own_group(&mut cmd).spawn().unwrap();
        let guard = GroupKill::new(&child);
        let (out, cut) = read_capped(child.stdout.take(), 1000, &guard).await;
        assert!(cut);
        assert_eq!(out.len(), 1000);
        let status = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait())
            .await
            .expect("killed at the cap")
            .unwrap();
        assert_eq!(status.code(), None, "ended by a signal");
    }
}
