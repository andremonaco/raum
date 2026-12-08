//! Running one suggested command for the user, in one of two places:
//!
//! * In the agent, through its harness's own shell escape: [`agent_script`]
//!   writes the command to a private script, and the harness is handed the
//!   one line that runs it.
//! * In a shell pane, typed at its prompt as if the user had typed it
//!   ([`type_into_shell`]): the pane stays a shell, and the command lands in
//!   its history.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use raum_core::harness::shell_single_quote;
use raum_core::suggested_commands::{MAX_COMMAND_BYTES, ShellDialect};
use raum_tmux::TmuxManager;
use serde::Deserialize;
use tempfile::TempDir;

use crate::prompt_delivery::lead_pane;

/// The start of the error a busy terminal answers with. On it, and on
/// [`GONE`], the frontend opens another terminal for the command.
pub(crate) const BUSY: &str = "the terminal is busy";
/// The error of a terminal whose shell exited, or that is no shell pane raum
/// tracks.
pub(crate) const GONE: &str = "the terminal is gone";

/// How often a shell's prompt is looked at while waiting for it.
const PROMPT_POLL: Duration = Duration::from_millis(50);
/// How long a command just typed may take to leave the prompt. Until it has,
/// the shell looks idle, and another command typed then would reach the
/// first one's input instead.
const LEAVE_PROMPT: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Deserialize)]
pub struct CommandSpec {
    pub text: String,
    #[serde(default)]
    pub(crate) shell: ShellDialect,
}

pub(super) fn validate_command(text: &str) -> Result<(), String> {
    if text.trim().is_empty()
        || text.len() > MAX_COMMAND_BYTES
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err(
            "the command is empty, exceeds the size limit, or contains control characters".into(),
        );
    }
    Ok(())
}

fn interpreter(shell: ShellDialect) -> Result<PathBuf, String> {
    Ok(PathBuf::from(match shell {
        ShellDialect::Bash => "/bin/bash",
        ShellDialect::Sh => "/bin/sh",
        ShellDialect::Ksh => "/bin/ksh",
        ShellDialect::Zsh | ShellDialect::Default => "/bin/zsh",
        ShellDialect::Fish => {
            return which::which("fish")
                .map_err(|_| "the command requires fish, which is not on PATH".into());
        }
    }))
}

/// The prompt the agent script shows the command it runs after. The native
/// grid puts no run button after it (`CommandLocator.runPrompt`): the button
/// stays on the reply that suggested the command.
const RUN_PROMPT: &str = "raum$";

/// A private script that shows `command`, checks its syntax with the shell
/// of its dialect, runs it, and removes itself. Returns its directory (keep
/// it: the harness runs the script after this returns) and the line to hand
/// the harness.
pub(super) fn agent_script(command: &CommandSpec) -> Result<(TempDir, String), String> {
    validate_command(&command.text)?;
    let dir = temp_dir()?;
    let shell = shell_single_quote(&interpreter(command.shell)?.to_string_lossy());
    let source = dir.path().join("source");
    fs::write(&source, format!("{}\n", command.text))
        .map_err(|e| format!("write shell source: {e}"))?;
    let source = shell_single_quote(&source.to_string_lossy());
    let dir_arg = shell_single_quote(&dir.path().to_string_lossy());
    let script = dir.path().join("run");
    fs::write(
        &script,
        format!(
            "trap {cleanup} EXIT\ntrap 'exit 130' INT\ntrap 'exit 143' TERM\n\
             printf '%s %s\\n' {prompt} {display}\n\
             {shell} -n {source} || exit \"$?\"\n\
             {shell} {source}\n",
            cleanup = shell_single_quote(&format!("/bin/rm -rf -- {dir_arg}")),
            prompt = shell_single_quote(RUN_PROMPT),
            // From its first nonblank line on, so that line is after the prompt.
            display = shell_single_quote(command.text.trim_start()),
        ),
    )
    .map_err(|e| format!("write agent script: {e}"))?;
    let launch = format!("/bin/sh {}", shell_single_quote(&script.to_string_lossy()));
    Ok((dir, launch))
}

fn temp_dir() -> Result<TempDir, String> {
    tempfile::Builder::new()
        .prefix("raum-cmd-")
        .tempdir_in("/tmp")
        .map_err(|e| format!("create private command directory: {e}"))
}

/// The panes something is being typed into right now. One write at a time
/// per pane: two would interleave their keystrokes.
#[derive(Debug, Default)]
pub(crate) struct PaneWrites {
    panes: Mutex<HashSet<String>>,
}

/// A claim on one pane, released when dropped.
pub(super) struct PaneWrite<'a> {
    writes: &'a PaneWrites,
    pane: &'a str,
}

impl Drop for PaneWrite<'_> {
    fn drop(&mut self) {
        self.writes
            .panes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(self.pane);
    }
}

impl PaneWrites {
    /// Claim `pane`, or `None` while another write to it is under way.
    pub(super) fn claim<'a>(&'a self, pane: &'a str) -> Option<PaneWrite<'a>> {
        self.panes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(pane.to_string())
            .then_some(PaneWrite { writes: self, pane })
    }
}

/// The shell `command` (tmux's `pane_current_command`) names, if it is one:
/// a login shell shows as `-zsh`.
fn shell_name(command: &str) -> Option<&str> {
    let name = command.rsplit('/').next()?.trim_start_matches('-');
    matches!(
        name,
        "zsh" | "bash" | "fish" | "sh" | "dash" | "ksh" | "mksh" | "tcsh" | "csh" | "nu"
    )
    .then_some(name)
}

/// Where a shell pane is.
#[derive(Debug, PartialEq, Eq)]
enum Prompt {
    /// At its prompt, waiting for a line. `bracketed`: it takes a paste as
    /// one piece (bracketed paste on).
    Ready { bracketed: bool },
    /// Running `command`, or still starting up.
    Busy { command: String },
    /// Its shell exited.
    Gone,
}

fn prompt(tmux: &TmuxManager, session: &str, pane: &str) -> Result<Prompt, String> {
    let screen = tmux
        .capture_prompt(pane)
        .map_err(|e| format!("read the terminal: {e}"))?;
    if screen.dead {
        return Ok(Prompt::Gone);
    }
    let command = tmux
        .pane_context(session)
        .map_err(|e| format!("read the terminal: {e}"))?
        .current_command;
    let Some(shell) = shell_name(&command) else {
        return Ok(Prompt::Busy { command });
    };
    // zsh and fish switch bracketed paste on only while their line editor
    // waits for input: not while their startup files run or a builtin reads.
    // bash does too from 5.1 on, but macOS's own bash, sh and the rest never
    // do: for them, the shell being in front is all there is to go by.
    if screen.bracketed_paste || !matches!(shell, "zsh" | "fish") {
        Ok(Prompt::Ready {
            bracketed: screen.bracketed_paste,
        })
    } else {
        Ok(Prompt::Busy { command })
    }
}

/// Type `text` at the prompt of the shell in `session` and run it, as if the
/// user had typed it. `wait` is how long the shell may take to get to its
/// prompt: a new pane's shell is still starting up. A shell that is not at
/// its prompt by then is busy, and nothing is typed.
pub(crate) fn type_into_shell(
    tmux: &TmuxManager,
    writes: &PaneWrites,
    session: &str,
    text: &str,
    wait: Duration,
) -> Result<(), String> {
    validate_command(text)?;
    let pane = lead_pane(tmux, session).map_err(|_| GONE.to_string())?;
    let Some(_write) = writes.claim(&pane) else {
        return Err(busy("another command"));
    };
    let until = Instant::now() + wait;
    let bracketed = loop {
        match prompt(tmux, session, &pane)? {
            Prompt::Ready { bracketed } => break bracketed,
            Prompt::Gone => return Err(GONE.into()),
            Prompt::Busy { command } if Instant::now() >= until => {
                return Err(busy(&command));
            }
            Prompt::Busy { .. } => std::thread::sleep(PROMPT_POLL),
        }
    };
    let send = |key: &str| {
        tmux.send_key(&pane, key)
            .map_err(|e| format!("type into the terminal: {e}"))
    };
    // A draft at the prompt would run as one line with the command: clear
    // the line first (zsh, bash and fish keep it in their kill ring). The
    // line editors' default keys end the line and kill it; a shell without
    // one takes Ctrl-U as the terminal's kill character.
    send("C-e")?;
    send("C-u")?;
    let buffer = format!("raum-run-{}", uuid::Uuid::new_v4());
    tmux.paste_into_pane(&pane, &buffer, text.trim_end().as_bytes(), bracketed)
        .map_err(|e| format!("type into the terminal: {e}"))?;
    send("Enter")?;
    // Hold the pane until the command has left the prompt (or was done at
    // once), so the next one cannot be typed into its input.
    let until = Instant::now() + LEAVE_PROMPT;
    while Instant::now() < until && matches!(prompt(tmux, session, &pane), Ok(Prompt::Ready { .. }))
    {
        std::thread::sleep(PROMPT_POLL);
    }
    Ok(())
}

/// Why nothing was typed: the terminal is running `command`.
fn busy(command: &str) -> String {
    let command = command.trim_start_matches('-');
    if command.is_empty() {
        BUSY.to_string()
    } else {
        format!("{BUSY} ({command})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::process::Command;
    use std::thread;

    #[test]
    fn the_agent_script_shows_and_runs_a_command_then_removes_itself() {
        let (dir, launch) = agent_script(&CommandSpec {
            text: "/bin/cat <<'EOF'\nhello\n$ USER\nEOF\nprintf '%s\\n' foo\\\nbar".into(),
            shell: ShellDialect::Bash,
        })
        .unwrap();
        let path = dir.keep();
        let result = Command::new("/bin/sh")
            .args(["-c", &launch])
            .output()
            .unwrap();
        assert!(result.status.success());
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(stdout.starts_with("raum$ /bin/cat <<'EOF'\n"), "{stdout:?}");
        assert!(stdout.ends_with("hello\n$ USER\nfoobar\n"), "{stdout:?}");
        assert!(!path.exists());
    }

    #[test]
    fn the_agent_script_checks_the_syntax_before_running_anything() {
        let (dir, launch) = agent_script(&CommandSpec {
            text: "printf first\nif true; then".into(),
            shell: ShellDialect::Sh,
        })
        .unwrap();
        let _ = dir.keep();
        let result = Command::new("/bin/sh")
            .args(["-c", &launch])
            .output()
            .unwrap();
        assert!(!result.status.success());
        // Shown, but not run: `printf first` would print `first` after it.
        assert_eq!(
            String::from_utf8_lossy(&result.stdout),
            "raum$ printf first\nif true; then\n"
        );
    }

    #[test]
    fn a_login_shell_is_a_shell_and_a_program_is_not() {
        assert_eq!(shell_name("-zsh"), Some("zsh"));
        assert_eq!(shell_name("/opt/homebrew/bin/fish"), Some("fish"));
        assert_eq!(shell_name("bash"), Some("bash"));
        assert_eq!(shell_name("node"), None);
        assert_eq!(shell_name(""), None);
        assert_eq!(busy("-zsh"), "the terminal is busy (zsh)");
        assert_eq!(busy(""), "the terminal is busy");
    }

    /// A private tmux server whose `shell` session runs zsh without any
    /// startup files.
    struct Shell(TmuxManager);

    impl Drop for Shell {
        fn drop(&mut self) {
            let _ = self.0.kill_server();
        }
    }

    impl Shell {
        fn wait(&self, what: &str, done: impl Fn(&str) -> bool) {
            let until = Instant::now() + Duration::from_secs(8);
            loop {
                let screen = self.0.capture_visible_text("shell").unwrap_or_default();
                if done(&screen) {
                    return;
                }
                assert!(Instant::now() < until, "{what}; screen:\n{screen}");
                thread::sleep(Duration::from_millis(50));
            }
        }
    }

    #[test]
    fn a_command_is_typed_at_the_prompt_and_the_shell_stays() {
        let _path = super::super::tests::ENV_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if Command::new("tmux").arg("-V").output().is_err() {
            return;
        }
        let shell = Shell(TmuxManager::with_socket(format!(
            "raum-type-test-{}",
            uuid::Uuid::new_v4()
        )));
        let tmux = &shell.0;
        tmux.new_session(
            "shell",
            Path::new("/tmp"),
            Some("placeholder"),
            Some((100, 25)),
        )
        .unwrap();
        tmux.respawn_with("shell", "exec /bin/zsh -f -i").unwrap();
        let writes = PaneWrites::default();

        // A new shell: typed once its prompt is up, and the shell stays.
        type_into_shell(
            tmux,
            &writes,
            "shell",
            "echo one-$((40 + 2))",
            Duration::from_secs(8),
        )
        .unwrap();
        shell.wait("the command never ran", |s| s.contains("one-42"));
        assert!(matches!(
            prompt(tmux, "shell", &lead_pane(tmux, "shell").unwrap()),
            Ok(Prompt::Ready { bracketed: true })
        ));

        // A draft at the prompt is cleared, not run with the command; a
        // command over several lines runs as one.
        tmux.send_literal("shell", "rm -rf nothing-here").unwrap();
        type_into_shell(
            tmux,
            &writes,
            "shell",
            "for n in 1 2; do\n  echo two-$n\ndone\n",
            Duration::ZERO,
        )
        .unwrap();
        shell.wait("the loop never ran", |s| s.contains("two-2"));
        let screen = tmux.capture_visible_text("shell").unwrap();
        assert!(!screen.contains("rm -rf"), "{screen}");

        // Busy running something else: nothing is typed.
        type_into_shell(tmux, &writes, "shell", "sleep 30", Duration::ZERO).unwrap();
        let error = type_into_shell(
            tmux,
            &writes,
            "shell",
            "echo three",
            Duration::from_millis(300),
        )
        .unwrap_err();
        assert_eq!(error, "the terminal is busy (sleep)");
        tmux.send_key("shell", "C-c").unwrap();
        type_into_shell(tmux, &writes, "shell", "echo four", Duration::from_secs(4)).unwrap();
        shell.wait("the next command never ran", |s| {
            s.lines().any(|l| l.trim() == "four")
        });
        assert!(
            !tmux
                .capture_visible_text("shell")
                .unwrap()
                .contains("three")
        );

        // Its shell exited (raum keeps the dead pane): the terminal is gone.
        type_into_shell(tmux, &writes, "shell", "exit", Duration::ZERO).unwrap();
        let until = Instant::now() + Duration::from_secs(8);
        while tmux
            .check_pane_dead("shell")
            .is_ok_and(|dead| dead.is_none())
        {
            assert!(Instant::now() < until, "the shell never exited");
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            type_into_shell(tmux, &writes, "shell", "echo five", Duration::ZERO).unwrap_err(),
            GONE
        );
    }
}
