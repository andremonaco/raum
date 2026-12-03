//! Run selected shell source without injecting it into a user's shell prompt.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};

use raum_core::harness::shell_single_quote;
use raum_core::suggested_commands::{MAX_COMMAND_BYTES, MAX_COMMANDS, ShellDialect};
use raum_tmux::TmuxManager;
use serde::Deserialize;
use tempfile::TempDir;

const OUTPUT_BYTES: usize = 8 * 1024;
const TRANSCRIPT_TAIL_BYTES: usize = 64 * 1024;

const BUSY: &str = "the shell pane is busy with another run";
const UNAVAILABLE: &str = "the shell pane is no longer a managed command runner";

#[derive(Debug, Clone, Deserialize)]
pub struct CommandSpec {
    pub text: String,
    #[serde(default)]
    pub(crate) shell: ShellDialect,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellRunRequest {
    pub run_id: String,
    pub agent_session_id: String,
    pub commands: Vec<CommandSpec>,
}

pub(super) fn validate_commands(commands: &[CommandSpec]) -> Result<(), String> {
    if commands.is_empty() || commands.len() > MAX_COMMANDS {
        return Err("select commands to run".into());
    }
    if commands.iter().any(|command| {
        command.text.trim().is_empty()
            || command.text.len() > MAX_COMMAND_BYTES
            || command
                .text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    }) {
        return Err(
            "a command is empty, exceeds the size limit, or contains control characters".into(),
        );
    }
    Ok(())
}

pub(super) fn describe_commands(commands: &[CommandSpec]) -> String {
    commands
        .iter()
        .map(|command| command.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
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

/// A wrapper runs one child per consecutive group of the same dialect. Commands
/// within a group share shell state and each selected unit has its own AND
/// operand, so operators inside one card entry cannot escape the chain.
fn write_commands(
    dir: &Path,
    commands: &[CommandSpec],
    show_commands: bool,
) -> Result<PathBuf, String> {
    validate_commands(commands)?;
    let mut wrapper = String::new();
    let mut execution = String::new();
    if show_commands {
        let quoted = shell_single_quote(&describe_commands(commands));
        let _ = writeln!(wrapper, "printf '$ %s\\n' {quoted}");
    }
    for (index, group) in commands.chunk_by(|a, b| a.shell == b.shell).enumerate() {
        let dialect = group[0].shell;
        let shell = interpreter(dialect)?;
        let mut source = String::new();
        for (index, command) in group.iter().enumerate() {
            if index != 0 {
                source.push_str(if dialect == ShellDialect::Fish {
                    "; and "
                } else {
                    " && "
                });
            }
            if dialect == ShellDialect::Fish {
                let _ = write!(source, "begin\n{}\nend", command.text);
            } else {
                let _ = write!(source, "{{\n{}\n}}", command.text);
            }
        }
        let path = dir.join(format!("source-{index}"));
        fs::write(&path, source).map_err(|e| format!("write shell source: {e}"))?;
        let shell = shell_single_quote(&shell.to_string_lossy());
        let path = shell_single_quote(&path.to_string_lossy());
        // Parse each unit with its intended interpreter before running any of
        // the selected commands. The shell's diagnostic is visible in the pane.
        let _ = writeln!(wrapper, "{shell} -n {path} || exit \"$?\"");
        let _ = writeln!(execution, "{shell} {path} || exit \"$?\"");
    }
    wrapper.push_str(&execution);
    let path = dir.join("commands");
    fs::write(&path, wrapper).map_err(|e| format!("write command script: {e}"))?;
    Ok(path)
}

pub(super) fn agent_script(commands: &[CommandSpec]) -> Result<(TempDir, String), String> {
    let dir = temp_dir()?;
    let commands = write_commands(dir.path(), commands, true)?;
    let dir_arg = shell_single_quote(&dir.path().to_string_lossy());
    let commands = shell_single_quote(&commands.to_string_lossy());
    let script = dir.path().join("run");
    fs::write(
        &script,
        format!(
            "trap {cleanup} EXIT\ntrap 'exit 130' INT\ntrap 'exit 143' TERM\n/bin/sh {commands}\n",
            cleanup = shell_single_quote(&format!("/bin/rm -rf -- {dir_arg}"))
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

#[derive(Debug)]
pub(crate) struct ShellRun {
    request: ShellRunRequest,
    dir: TempDir,
    launch: String,
}

impl ShellRun {
    fn new(request: ShellRunRequest) -> Result<Self, String> {
        let dir = temp_dir()?;
        let commands = write_commands(dir.path(), &request.commands, false)?;
        let runner = dir.path().join("runner");
        let transcript = dir.path().join("output");
        let stream = dir.path().join("stream");
        let fifo = Command::new("/usr/bin/mkfifo")
            .arg(&stream)
            .status()
            .map_err(|e| format!("start mkfifo: {e}"))?;
        if !fifo.success() {
            return Err("could not create the command transcript stream".into());
        }
        let status = dir.path().join("status");
        let pending_status = dir.path().join("status-pending");
        let quote = |p: &Path| shell_single_quote(&p.to_string_lossy());
        let display = shell_single_quote(&describe_commands(&request.commands));
        fs::write(
            &runner,
            format!(
                "printf '$ %s\\n' {display}\n\
                 /usr/bin/tail -c {buffer} < {stream} > {output} &\n\
                 collector=$!\n\
                 exec 3> {stream}\n\
                 /usr/bin/script -q -e {stream} /bin/sh {commands} 3>&-\n\
                 code=$?\n\
                 exec 3>&-\n\
                 wait \"$collector\"\n\
                 printf '\\n[Command finished with exit code %s]\\n' \"$code\"\n\
                 printf '%s\\n' \"$code\" > {pending} && /bin/mv {pending} {status} || exit 1\n\
                 exec /usr/bin/tail -f /dev/null\n",
                buffer = TRANSCRIPT_TAIL_BYTES + 1,
                stream = quote(&stream),
                output = quote(&transcript),
                commands = quote(&commands),
                pending = quote(&pending_status),
                status = quote(&status)
            ),
        )
        .map_err(|e| format!("write shell runner: {e}"))?;
        let launch = format!("exec /bin/sh {}", quote(&runner));
        Ok(Self {
            request,
            dir,
            launch,
        })
    }

    pub(super) fn request(&self) -> &ShellRunRequest {
        &self.request
    }

    pub(super) fn finished(&self, tmux: &TmuxManager, pane: &str) -> Result<bool, String> {
        if self.dir.path().join("status").is_file() {
            return Ok(true);
        }
        if tmux
            .check_pane_dead(pane)
            .map_err(|e| format!("check shell pane: {e}"))?
            .is_some()
        {
            return Err("the shell closed before recording a result".into());
        }
        Ok(false)
    }

    pub(super) fn exit_code(&self) -> Result<i32, String> {
        fs::read_to_string(self.dir.path().join("status"))
            .map_err(|e| format!("read the command exit status: {e}"))?
            .trim()
            .parse()
            .map_err(|e| format!("invalid command exit status: {e}"))
    }

    pub(super) fn output(&self) -> Result<String, String> {
        let mut file = File::open(self.dir.path().join("output"))
            .map_err(|e| format!("read the command transcript: {e}"))?;
        let length = file
            .metadata()
            .map_err(|e| format!("read transcript length: {e}"))?
            .len();
        let start = length.saturating_sub(TRANSCRIPT_TAIL_BYTES as u64);
        file.seek(SeekFrom::Start(start))
            .map_err(|e| format!("seek in the command transcript: {e}"))?;
        let mut bytes = Vec::new();
        file.take(TRANSCRIPT_TAIL_BYTES as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("read the command transcript: {e}"))?;
        Ok(output_tail(&bytes, start > 0))
    }
}

/// Remove terminal formatting and control characters from the recorded PTY
/// stream. The original transcript remains private and is kept for this run.
fn output_tail(bytes: &[u8], truncated: bool) -> String {
    let input = String::from_utf8_lossy(bytes);
    let mut text = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | '^' | '_') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                Some('(' | ')') => {
                    chars.next();
                }
                _ => {}
            },
            '\n' | '\t' => text.push(c),
            '\x08' if !text.ends_with('\n') => {
                text.pop();
            }
            c if !c.is_control() => text.push(c),
            _ => {}
        }
    }
    let text = text.trim_end();
    let mut start = text.len().saturating_sub(OUTPUT_BYTES);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    if start > 0 || truncated {
        format!("… (earlier output cut)\n{}", &text[start..])
    } else {
        text.to_string()
    }
}

#[derive(Debug, Default)]
pub(crate) struct CommandRuns {
    shells: Mutex<HashMap<String, Arc<ShellRun>>>,
    deliveries: Mutex<HashSet<String>>,
    start_failures: Mutex<HashMap<String, String>>,
}

pub(super) struct Delivery<'a> {
    runs: &'a CommandRuns,
    pane: &'a str,
}

impl Drop for Delivery<'_> {
    fn drop(&mut self) {
        self.runs
            .deliveries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(self.pane);
    }
}

impl CommandRuns {
    pub(super) fn delivery<'a>(&'a self, pane: &'a str) -> Result<Delivery<'a>, String> {
        if self
            .deliveries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(pane.to_string())
        {
            Ok(Delivery { runs: self, pane })
        } else {
            Err("another action is already writing to the agent's prompt".into())
        }
    }

    /// Only a pane created for this feature can be reused. Claim it before
    /// talking to tmux so a parallel invocation cannot replace the same job.
    pub(crate) fn start(
        &self,
        tmux: &TmuxManager,
        pane: &str,
        request: ShellRunRequest,
        fresh: bool,
    ) -> Result<(), String> {
        let previous = {
            let shells = self.shells.lock().unwrap_or_else(PoisonError::into_inner);
            shells.get(pane).cloned()
        };
        match &previous {
            Some(run) if run.dir.path().join("status").is_file() => {}
            None if fresh => {}
            Some(_) => return Err(BUSY.into()),
            None => return Err(UNAVAILABLE.into()),
        }
        let run = Arc::new(ShellRun::new(request)?);
        {
            let mut shells = self.shells.lock().unwrap_or_else(PoisonError::into_inner);
            match (shells.get(pane), &previous) {
                (Some(current), Some(previous)) if Arc::ptr_eq(current, previous) => {}
                (None, None) => {}
                _ => return Err(BUSY.into()),
            }
            shells.insert(pane.to_string(), run.clone());
        }
        let launched = if let Some(previous) = &previous {
            let previous_dir = previous
                .dir
                .path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            tmux.respawn_managed_script(pane, &previous_dir, &run.dir.path().join("runner"))
        } else {
            tmux.respawn_with(pane, &run.launch).map(|()| true)
        };
        match launched {
            Ok(true) => return Ok(()),
            Err(ref error) if error.is_timeout() => {
                if tmux.pane_launch(pane).is_ok_and(|launch| {
                    !launch.dead && launch.start_command.trim_matches('"') == run.launch
                }) {
                    return Ok(());
                }
                // tmux may still launch it. Keep the claim while the outcome
                // is unclear instead of putting the last run back.
                return Err(format!("could not confirm the shell run: {error}"));
            }
            Ok(false) | Err(_) => {}
        }

        let mut shells = self.shells.lock().unwrap_or_else(PoisonError::into_inner);
        if shells
            .get(pane)
            .is_some_and(|current| Arc::ptr_eq(current, &run))
        {
            if let Some(previous) = previous {
                shells.insert(pane.to_string(), previous);
            } else {
                shells.remove(pane);
            }
        }
        match launched {
            Err(error) => Err(format!("start the shell run: {error}")),
            Ok(_) => Err(UNAVAILABLE.into()),
        }
    }

    pub(crate) fn record_start_failure(&self, pane: &str, error: String) {
        self.start_failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(pane.into(), error);
    }

    pub(super) fn get(&self, pane: &str, run_id: &str) -> Result<Arc<ShellRun>, String> {
        if let Some(error) = self
            .start_failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(pane)
        {
            return Err(error.clone());
        }
        self.shells
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(pane)
            .filter(|run| run.request.run_id == run_id)
            .cloned()
            .ok_or_else(|| "that run is no longer available in the shell pane".into())
    }

    pub(crate) fn forget(&self, pane: &str) {
        self.start_failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(pane);
        self.shells
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(pane);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::{Duration, Instant};

    fn bash(text: &str) -> CommandSpec {
        CommandSpec {
            text: text.into(),
            shell: ShellDialect::Bash,
        }
    }

    #[test]
    fn scripts_preserve_heredocs_and_individual_chain_operands() {
        let dir = temp_dir().unwrap();
        let script = write_commands(
            dir.path(),
            &[
                bash("/bin/cat <<'EOF'\nhello\n$ USER\nEOF\nprintf '%s\\n' foo\\\nbar"),
                bash("false"),
                bash("printf skipped || printf also-skipped"),
            ],
            false,
        )
        .unwrap();
        let result = Command::new("/bin/sh").arg(script).output().unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert_eq!(
            String::from_utf8_lossy(&result.stdout),
            "hello\n$ USER\nfoobar\n"
        );
    }

    #[test]
    fn script_syntax_is_checked_before_running_any_group() {
        let dir = temp_dir().unwrap();
        let malformed = CommandSpec {
            text: "if true; then".into(),
            shell: ShellDialect::Sh,
        };
        let script = write_commands(dir.path(), &[bash("printf first"), malformed], false).unwrap();
        let result = Command::new("/bin/sh").arg(script).output().unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
    }

    fn wait_for(condition: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(8);
        while !condition() {
            assert!(Instant::now() < until, "timed out waiting for tmux");
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn runner_has_a_tty_tracks_large_output_and_reuses_only_its_own_pane() {
        let _path = super::super::tests::ENV_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if cfg!(not(target_os = "macos")) || Command::new("tmux").arg("-V").output().is_err() {
            return;
        }

        struct TestServer(TmuxManager);
        impl Drop for TestServer {
            fn drop(&mut self) {
                let _ = self.0.kill_server();
            }
        }
        let server = TestServer(TmuxManager::with_socket(format!(
            "raum-run-test-{}",
            uuid::Uuid::new_v4()
        )));
        let tmux = &server.0;
        tmux.new_session(
            "runner",
            Path::new("/tmp"),
            Some("placeholder"),
            Some((100, 25)),
        )
        .unwrap();
        let runs = CommandRuns::default();
        let request = |id: &str, cmd| ShellRunRequest {
            run_id: id.into(),
            agent_session_id: "agent".into(),
            commands: vec![bash(cmd)],
        };
        runs.start(tmux, "runner", request("first",
            "test -t 0 && test -t 1 && printf 'type here: ' && read -r reply && /usr/bin/seq 1 30000 && printf 'answer: %s\\n' \"$reply\""), true).unwrap();
        let first = runs.get("runner", "first").unwrap();
        wait_for(|| {
            tmux.capture_visible_text("runner")
                .is_ok_and(|text| text.lines().any(|line| line.trim() == "type here:"))
        });
        assert_eq!(
            runs.start(tmux, "runner", request("next", "echo other"), false)
                .unwrap_err(),
            BUSY
        );
        tmux.send_literal("runner", "hello").unwrap();
        tmux.send_key("runner", "Enter").unwrap();
        wait_for(|| first.finished(tmux, "runner") == Ok(true));
        assert_eq!(first.exit_code().unwrap(), 0);
        let output = first.output().unwrap();
        assert!(output.starts_with("… (earlier output cut)"));
        assert!(output.ends_with("30000\nanswer: hello"), "{output:?}");
        assert!(!output.contains("type here"));
        runs.start(tmux, "runner", request("next", "echo other"), false)
            .unwrap();
        assert!(runs.get("runner", "first").is_err());
        let next = runs.get("runner", "next").unwrap();
        wait_for(|| next.finished(tmux, "runner") == Ok(true));
        assert_eq!(next.output().unwrap(), "other");

        tmux.respawn_with("runner", "exec /bin/bash --noprofile --norc -i")
            .unwrap();
        assert_eq!(
            runs.start(tmux, "runner", request("third", "echo third"), false)
                .unwrap_err(),
            UNAVAILABLE
        );
    }
}
