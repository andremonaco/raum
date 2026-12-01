//! "Open in Terminal": hand a session to the user's own terminal emulator.
//!
//! Every pane is a tmux session on raum's socket, so any terminal can show it
//! with a plain `tmux attach`. That is the escape hatch for the cases the
//! embedded renderer serves worst — a very long scrollback, a huge paste, a
//! native terminal's own search — and it costs raum nothing: the external
//! client is a second view of the same session, not a copy. raum keeps owning
//! the window size (`window-size manual`), so the two views stay in step.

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

/// The attach command as one shell line. `=` makes tmux match the session name
/// exactly instead of by prefix.
fn attach_command(binary: &Path, socket: &str, session_id: &str) -> String {
    format!(
        "exec '{}' -L '{}' attach-session -t '={}'",
        binary.display(),
        socket,
        session_id
    )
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// macOS: `.command` files open in the user's default terminal handler
/// (Terminal.app unless they changed it).
#[cfg(target_os = "macos")]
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

/// Linux has no single "default terminal"; try the standard launchers in
/// order of how deliberately the user chose them.
#[cfg(not(target_os = "macos"))]
fn launch(script: &Path) -> Result<(), String> {
    let mut candidates: Vec<(String, Vec<&str>)> = vec![("xdg-terminal-exec".into(), vec![])];
    if let Ok(term) = std::env::var("TERMINAL")
        && !term.is_empty()
    {
        candidates.push((term, vec!["-e"]));
    }
    for (bin, args) in [
        ("x-terminal-emulator", vec!["-e"]),
        ("ghostty", vec!["-e"]),
        ("kitty", vec![]),
        ("wezterm", vec!["start", "--"]),
        ("alacritty", vec!["-e"]),
        ("foot", vec![]),
        ("gnome-terminal", vec!["--"]),
        ("konsole", vec!["-e"]),
        ("xterm", vec!["-e"]),
    ] {
        candidates.push((bin.to_string(), args));
    }
    for (bin, args) in candidates {
        if which::which(&bin).is_err() {
            continue;
        }
        let spawned = Command::new(&bin)
            .args(&args)
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if spawned.is_ok() {
            return Ok(());
        }
    }
    Err("no terminal emulator found (set $TERMINAL)".into())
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
        write_attach_script(&script, &attach_command(&binary, &tmux.socket, &session_id))
            .map_err(|e| format!("write attach script: {e}"))?;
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
        let line = attach_command(Path::new("/opt/homebrew/bin/tmux"), "raum", "raum-shell-1");
        assert_eq!(
            line,
            "exec '/opt/homebrew/bin/tmux' -L 'raum' attach-session -t '=raum-shell-1'"
        );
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
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
