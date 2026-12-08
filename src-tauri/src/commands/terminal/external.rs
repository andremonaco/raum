//! "Open in Terminal": hand a session to the user's own terminal emulator.
//!
//! Every pane is a tmux session on raum's socket, so any terminal can show it
//! with a plain `tmux attach`. That is the escape hatch for the cases the
//! embedded renderer serves worst — a very long scrollback, a huge paste, a
//! native terminal's own search — and it costs raum nothing: the external
//! client is a second view of the same session, not a copy. raum keeps owning
//! the window size (`window-size manual`), so the two views stay in step.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::state::AppHandleState;

/// tmux targets are interpolated into a shell script below, so only the
/// characters raum itself ever puts in a session id are accepted.
fn is_safe_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// `value` as one single-quoted shell word. A `'` cannot appear inside single
/// quotes, so each one closes the quote, adds an escaped `'`, and reopens it.
/// POSIX quoting only: the script is run by `/bin/sh` (its `#!` line), never
/// by the user's shell, so fish's different single quotes do not apply.
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// The attach command as one shell line. `=` makes tmux match the session name
/// exactly instead of by prefix. The binary path and socket name are quoted
/// for the shell: a tmux installed under a directory with a `'` in its name
/// (a home directory like `o'brien`) would otherwise break the script. A
/// binary path that is not UTF-8 is refused: a lossy copy names another file.
fn attach_command(binary: &Path, socket: &str, session_id: &str) -> Result<String, String> {
    let binary = binary
        .to_str()
        .ok_or_else(|| format!("the tmux path is not UTF-8: {}", binary.display()))?;
    Ok(format!(
        "exec {} -L {} attach-session -t {}",
        shell_quote(binary),
        shell_quote(socket),
        shell_quote(&format!("={session_id}"))
    ))
}

fn attach_script_path(session_id: &str) -> PathBuf {
    raum_core::paths::state_dir()
        .join("attach")
        .join(format!("{session_id}.command"))
}

fn write_attach_script(path: &Path, command: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format!("#!/bin/sh\n{command}\n"))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// `.command` files open in the user's default terminal handler (Terminal.app
/// unless they changed it).
fn launch(script: &Path) -> Result<(), String> {
    Command::new("open")
        .arg(script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("open: {e}"))
        .and_then(|status| {
            status
                .success()
                .then_some(())
                .ok_or_else(|| format!("open exited with {status}"))
        })
}

/// Open `session_id` in the user's terminal emulator.
#[tauri::command]
pub async fn terminal_open_external(
    state: tauri::State<'_, AppHandleState>,
    session_id: String,
) -> Result<(), String> {
    if !is_safe_session_id(&session_id) {
        return Err("invalid session id".into());
    }
    let tmux = state.tmux.clone();
    tokio::task::spawn_blocking(move || {
        let exists = tmux
            .list_sessions()
            .map_err(|e| e.to_string())?
            .iter()
            .any(|s| s.id == session_id);
        if !exists {
            return Err("not-found".to_string());
        }
        // A bare `tmux` would be resolved by the terminal's own shell, which
        // may find a different build than the one serving raum's socket.
        let binary = which::which(&tmux.binary).unwrap_or_else(|_| tmux.binary.clone());
        let script = attach_script_path(&session_id);
        let command = attach_command(&binary, &tmux.socket, &session_id)?;
        write_attach_script(&script, &command).map_err(|e| format!("write attach script: {e}"))?;
        launch(&script)
    })
    .await
    .map_err(|e| format!("spawn_blocking join: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_are_restricted_to_what_raum_generates() {
        assert!(is_safe_session_id("raum-claude-1796118321813-59020"));
        assert!(!is_safe_session_id(""));
        assert!(!is_safe_session_id("x'; rm -rf ~ #"));
        assert!(!is_safe_session_id("a b"));
        assert!(!is_safe_session_id("$(id)"));
    }

    #[test]
    fn attach_command_targets_the_exact_session_on_raums_socket() {
        let line =
            attach_command(Path::new("/opt/homebrew/bin/tmux"), "raum", "raum-shell-1").unwrap();
        assert_eq!(
            line,
            "exec '/opt/homebrew/bin/tmux' -L 'raum' attach-session -t '=raum-shell-1'"
        );
    }

    #[test]
    fn attach_command_survives_a_quote_in_the_tmux_path() {
        let line =
            attach_command(Path::new("/Users/o'brien/bin/tmux"), "raum", "raum-shell-1").unwrap();
        assert_eq!(
            line,
            r"exec '/Users/o'\''brien/bin/tmux' -L 'raum' attach-session -t '=raum-shell-1'"
        );
    }

    #[test]
    fn attach_command_refuses_a_tmux_path_that_is_not_utf8() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let binary = Path::new(OsStr::from_bytes(b"/opt/\xff/tmux"));
        assert!(attach_command(binary, "raum", "raum-shell-1").is_err());
    }

    #[test]
    fn attach_script_is_an_executable_shell_script() {
        let dir = std::env::temp_dir().join(format!("raum-attach-test-{}", std::process::id()));
        let path = dir.join("s.command");
        write_attach_script(&path, "exec true").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "#!/bin/sh\nexec true\n"
        );
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111);
        let _ = std::fs::remove_dir_all(dir);
    }
}
