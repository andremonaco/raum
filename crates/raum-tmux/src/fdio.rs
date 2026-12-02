//! The two system calls the bounded tmux I/O needs and `std` does not
//! offer: making a pipe non-blocking, and `poll(2)` with a timeout. Used by
//! `bounded::output_within` (one tmux call's pipes, on the calling thread)
//! and by the control client's writes (`control.rs`), so no write to tmux
//! and no read of a call's output can block past its budget.

#![allow(unsafe_code)]

use std::io;
use std::os::fd::RawFd;
use std::time::Duration;

/// Set `O_NONBLOCK` on `fd`: reads and writes that cannot proceed return
/// `ErrorKind::WouldBlock` instead of waiting.
pub(crate) fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fcntl` with F_GETFL/F_SETFL only reads and writes the file
    // status flags of `fd`, a descriptor the caller owns for the duration of
    // the call; no memory is passed.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as above.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// One descriptor to wait on: what to wait for (`POLLIN`, `POLLOUT`) and,
/// after [`poll`], what happened.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Watch {
    pub fd: RawFd,
    pub events: i16,
    pub revents: i16,
}

impl Watch {
    pub(crate) fn readable(fd: RawFd) -> Self {
        Self {
            fd,
            events: libc::POLLIN,
            revents: 0,
        }
    }

    pub(crate) fn writable(fd: RawFd) -> Self {
        Self {
            fd,
            events: libc::POLLOUT,
            revents: 0,
        }
    }

    /// Something happened: ready, closed or failed — the next read or write
    /// will not block (it may return 0, `EPIPE` or an error).
    pub(crate) fn fired(self) -> bool {
        self.revents != 0
    }
}

/// Wait until one of `watches` is ready or `timeout` passes (`Ok(false)`).
/// A signal interrupting the wait counts as "nothing yet" (`Ok(false)`); the
/// caller loops against its own deadline.
pub(crate) fn poll(watches: &mut [Watch], timeout: Duration) -> io::Result<bool> {
    let mut fds: Vec<libc::pollfd> = watches
        .iter()
        .map(|w| libc::pollfd {
            fd: w.fd,
            events: w.events,
            revents: 0,
        })
        .collect();
    let millis = libc::c_int::try_from(timeout.as_millis()).unwrap_or(libc::c_int::MAX);
    let count = libc::nfds_t::try_from(fds.len()).unwrap_or(libc::nfds_t::MAX);
    // SAFETY: `fds` is a live, properly initialised array of `count`
    // `pollfd`s for the duration of the call; `poll` writes only their
    // `revents` fields.
    let ready = unsafe { libc::poll(fds.as_mut_ptr(), count, millis) };
    if ready == -1 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(error);
    }
    for (watch, fd) in watches.iter_mut().zip(&fds) {
        watch.revents = fd.revents;
    }
    Ok(ready > 0)
}
