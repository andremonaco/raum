//! macOS TCC "responsible process" disclaiming for the tmux server spawn.
//!
//! Background: macOS Sequoia's TCC "App Data" protection prompts when a process
//! reads another app's data (`~/Library/Application Support/…`, other bundles'
//! containers, iCloud, …). TCC attributes that access to the *responsible
//! process* — and for anything raum spawns, the responsible process is
//! raum.app. Every shell in a pane, and every tool it runs (e.g. `pulumi`,
//! whose SDK/credential/plugin lookups walk several foreign app dirs), is a
//! descendant of the `-L raum` tmux *server* daemon, which is itself forked out
//! of raum. So all of their foreign-data reads get charged to raum.app and the
//! user gets "raum would like to access data from other apps" — repeatedly, one
//! prompt per distinct foreign container.
//!
//! The fix every terminal emulator uses (iTerm2, WezTerm, Ghostty): call the
//! private-but-ABI-stable `responsibility_spawnattrs_setdisclaim()` before
//! `posix_spawn`, so the spawned process becomes its *own* responsible process
//! and the chain from it downward is no longer attributed to the host app.
//!
//! We only disclaim the ONE spawn that births the server, because the server
//! parents every shell. Client commands (`capture-pane`, `attach-session`,
//! `load-buffer`, …) never parent a shell, so they don't need it.
//!
//! **This is opt-in** (`config.toml` → `terminals.disclaim_tcc_responsibility`,
//! default `false`), because moving responsibility onto `tmux` trades a
//! durable identity for a disposable one: raum.app is Developer-ID signed, so
//! TCC pins an "Allow" to it permanently and one Full Disk Access tick silences
//! the class outright — while the Homebrew `tmux` is ad-hoc signed
//! (`TeamIdentifier=not set`) at a version-pinned Cellar path, so decisions
//! don't stick and the same prompt returns over and over. Users who prefer the
//! emulator behaviour — shell-earned grants kept off raum.app's identity — turn
//! it on and pay that cost knowingly.

/// Birth the `-L <socket>` tmux server with its TCC responsibility disclaimed.
///
/// Runs `<binary> -L <socket> start-server ; set-option -s exit-empty off`
/// through `posix_spawn` with `responsibility_spawnattrs_setdisclaim`, so
/// the server daemon — and
/// therefore every shell and tool that runs under it — is its own TCC
/// "responsible process" instead of inheriting raum.app's.
///
/// The `exit-empty off` is load-bearing, not a tweak. Under tmux's default
/// (`exit-empty on`) a server with no sessions and no attached clients exits
/// the moment the birthing client detaches — which is *before* the caller's
/// `new-session` can reach it, since that's a whole fork+exec away. The
/// disclaimed server would die and the session would silently land on a second,
/// non-disclaimed server forked by the `new-session` client, leaving
/// responsibility with raum.app and this call a no-op. Turning it off keeps the
/// disclaimed server alive across the gap; the cost is that an opted-in socket
/// keeps its (idle, near-free) server after the last session is killed instead
/// of reaping it.
///
/// `start-server` is a no-op when a server already exists, so this is safe to
/// call on every session creation; the guarantee it provides is only that
/// *whenever the server is born, it's born disclaimed*. A server left alive by
/// a non-disclaimed birth is not retroactively fixed — it self-heals the next
/// time the server is created from cold.
pub fn birth_server(
    binary: &std::path::Path,
    socket: &str,
    budget: std::time::Duration,
) -> std::io::Result<()> {
    imp::birth_server(binary, socket, budget)
}

#[allow(unsafe_code)]
mod imp {
    use std::ffi::CString;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::time::{Duration, Instant};

    // SAFETY (whole block): these are libSystem spawn primitives. Every pointer
    // handed to them (argv entries, `devnull`, `server_dir`, `attr`, `fa`, `envp`) is derived
    // from a local that outlives the `posix_spawn` call, which fully consumes
    // its inputs before returning. attr/fa are initialised before use and
    // destroyed after; setter failures we ignore degrade to "not disclaimed" /
    // "stdio inherited", never to unsoundness. argv/envp are NUL-terminated and
    // the target binary is our own trusted tmux.
    unsafe extern "C" {
        // Private libSystem symbol, stable since 10.14 and used by every major
        // terminal to break TCC responsibility inheritance for child processes.
        // A disclaimed spawn makes the child its own TCC responsible process
        // instead of inheriting the caller's.
        fn responsibility_spawnattrs_setdisclaim(
            attrs: *mut libc::posix_spawnattr_t,
            disclaim: libc::c_int,
        ) -> libc::c_int;

        // The process environment. macOS forbids referencing `environ` directly
        // in a normally-linked image; this accessor is the blessed route. We
        // pass it through verbatim so the disclaimed server captures a global
        // environment byte-identical to a normal spawn (tmux seeds new sessions
        // from the server's start-time environment).
        fn _NSGetEnviron() -> *mut *const *const libc::c_char;

        // macOS 10.15+; not in the `libc` crate for Apple targets.
        fn posix_spawn_file_actions_addchdir_np(
            file_actions: *mut libc::posix_spawn_file_actions_t,
            path: *const libc::c_char,
        ) -> libc::c_int;
    }

    pub fn birth_server(binary: &Path, socket: &str, budget: Duration) -> io::Result<()> {
        let nul =
            |what: &str| io::Error::new(io::ErrorKind::InvalidInput, format!("{what} has NUL"));
        let path = CString::new(binary.as_os_str().as_bytes()).map_err(|_| nul("tmux path"))?;
        let arg_l = CString::new("-L").expect("literal has no NUL");
        let arg_socket = CString::new(socket.as_bytes()).map_err(|_| nul("socket"))?;
        let arg_cmd = CString::new("start-server").expect("literal has no NUL");
        let devnull = CString::new("/dev/null").expect("literal has no NUL");
        let server_dir = CString::new(crate::manager::SERVER_DIR).expect("literal has no NUL");
        // `start-server ; set-option -s exit-empty off` — the option keeps the
        // freshly born, session-less server from exiting before the caller's
        // `new-session` client can reach it. See the fn doc.
        let arg_sep = CString::new(";").expect("literal has no NUL");
        let arg_set = CString::new("set-option").expect("literal has no NUL");
        let arg_server_scope = CString::new("-s").expect("literal has no NUL");
        let arg_exit_empty = CString::new("exit-empty").expect("literal has no NUL");
        let arg_off = CString::new("off").expect("literal has no NUL");

        // NUL-terminated argv; entries borrow the CStrings above for the call.
        let mut argv: [*mut libc::c_char; 10] = [
            path.as_ptr().cast_mut(),
            arg_l.as_ptr().cast_mut(),
            arg_socket.as_ptr().cast_mut(),
            arg_cmd.as_ptr().cast_mut(),
            arg_sep.as_ptr().cast_mut(),
            arg_set.as_ptr().cast_mut(),
            arg_server_scope.as_ptr().cast_mut(),
            arg_exit_empty.as_ptr().cast_mut(),
            arg_off.as_ptr().cast_mut(),
            std::ptr::null_mut(),
        ];

        unsafe {
            let mut attr: libc::posix_spawnattr_t = std::mem::zeroed();
            if libc::posix_spawnattr_init(&raw mut attr) != 0 {
                return Err(io::Error::last_os_error());
            }
            // The whole point: disclaim TCC responsibility for the child so the
            // server (and its shells) are no longer attributed to raum.app.
            let _ = responsibility_spawnattrs_setdisclaim(&raw mut attr, 1);

            let mut fa: libc::posix_spawn_file_actions_t = std::mem::zeroed();
            if libc::posix_spawn_file_actions_init(&raw mut fa) != 0 {
                libc::posix_spawnattr_destroy(&raw mut attr);
                return Err(io::Error::last_os_error());
            }
            // Detach the fast-exiting start-server client from raum's stdio so a
            // stray byte can't land in raum's stdout/stderr. Best-effort.
            for fd in 0..=2 {
                let flags = if fd == 0 {
                    libc::O_RDONLY
                } else {
                    libc::O_WRONLY
                };
                libc::posix_spawn_file_actions_addopen(
                    &raw mut fa,
                    fd,
                    devnull.as_ptr(),
                    flags,
                    0 as libc::mode_t,
                );
            }

            // The server keeps the directory it is born in for good; see
            // `SERVER_DIR`. Best-effort like the stdio detach above.
            let _ = posix_spawn_file_actions_addchdir_np(&raw mut fa, server_dir.as_ptr());

            let envp = (*_NSGetEnviron()).cast::<*mut libc::c_char>();

            // `posix_spawnp` (not `posix_spawn`) so a bare `tmux` resolves via
            // $PATH, matching `std::process::Command`'s behaviour elsewhere.
            let mut pid: libc::pid_t = 0;
            let rc = libc::posix_spawnp(
                &raw mut pid,
                path.as_ptr(),
                &raw const fa,
                &raw const attr,
                argv.as_mut_ptr(),
                envp,
            );

            libc::posix_spawn_file_actions_destroy(&raw mut fa);
            libc::posix_spawnattr_destroy(&raw mut attr);

            if rc != 0 {
                return Err(io::Error::from_raw_os_error(rc));
            }

            // Reap start-server so it never lingers as a zombie. It exits as
            // soon as the server is up (or immediately, if one already ran);
            // one that does not within the budget is killed and reaped
            // (`crate::bounded`: no tmux call waits for good).
            let deadline = Instant::now() + budget;
            let mut status: libc::c_int = 0;
            loop {
                match libc::waitpid(pid, &raw mut status, libc::WNOHANG) {
                    0 if Instant::now() >= deadline => {
                        libc::kill(pid, libc::SIGKILL);
                        while libc::waitpid(pid, &raw mut status, 0) == -1
                            && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
                        {
                        }
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!("tmux start-server did not finish within {budget:?}"),
                        ));
                    }
                    0 => std::thread::sleep(Duration::from_millis(2)),
                    -1 => {
                        let e = io::Error::last_os_error();
                        if e.raw_os_error() != Some(libc::EINTR) {
                            return Err(e);
                        }
                    }
                    _ => break,
                }
            }
        }
        Ok(())
    }
}
