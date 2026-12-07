//! Worktree setup script, written by an agent: the pure half.
//!
//! Hydration makes most new worktrees runnable by itself: it clones every
//! gitignored path of the project root into them. What it cannot carry over —
//! a Python virtual environment, anything else that is bound to the folder it
//! was made in — has to be recreated by a command only the project knows. So
//! raum asks an agent, once per project, to read the project and write that
//! command down as a `postCreate` script.
//!
//! The agent runs headless and **read-only**, and where the harness can
//! enforce it (`Capabilities::denies_secret_paths`) it cannot read the
//! project's credential files either. It does not write the script to
//! disk: it replies with it, between two marker lines, and raum stores it.
//! By the user's choice the script is then used without a review step, so
//! worktrees are ready to run with nothing to do; the app tells the user, and
//! Project settings shows the script. Only a script that would replace what
//! already decides a project's setup waits for approval.
//!
//! raum owns the prompt ([`SETUP_PROMPT`]) and uses the headless entry point of
//! a supported read-only harness. The orchestration lives in
//! `src-tauri/src/commands/worktree_setup.rs`.

use std::fmt::Write as _;
use std::path::Path;

use crate::agent::AgentKind;

use crate::config::GateRole;
use crate::doppel::harness::{GateRun, harness_for};
use crate::harness::shell_single_quote;

/// Line that opens the script in the agent's reply.
pub const SCRIPT_BEGIN: &str = "RAUM_SETUP_SCRIPT_BEGIN";
/// Line that closes it.
pub const SCRIPT_END: &str = "RAUM_SETUP_SCRIPT_END";
/// Final line of a reply that says the project needs no script.
pub const NOT_NEEDED: &str = "RAUM_SETUP: NONE";

/// File name of an approved script, in the project's config directory. The
/// project's `postCreate` hook points at it.
pub const SCRIPT_FILE: &str = "worktree-setup.sh";
/// File name of a script that waits for the user's approval.
pub const PROPOSED_FILE: &str = "worktree-setup.proposed.sh";
/// File name of the agent's transcript of the last run.
pub const LOG_FILE: &str = "worktree-setup.log";

/// What the agent is told on top of [`SETUP_PROMPT`]. The markers are named
/// inside sentences on purpose: a harness that echoes its prompt into the
/// transcript must not produce a line that reads as an answer.
pub const SETUP_CONTRACT: &str = "You are running unattended for raum. Nobody can answer \
questions, so never ask and never wait for input. You are read-only: do not create, change or \
delete any file, do not install anything, do not run the project. Reply with a short summary of \
what the script does and why, then the complete script, with a line that is exactly \
`RAUM_SETUP_SCRIPT_BEGIN` before its first line and a line that is exactly \
`RAUM_SETUP_SCRIPT_END` after its last. If a new worktree needs nothing beyond what raum already \
does, send no script and end your reply with a final line that is exactly `RAUM_SETUP: NONE`.";

/// raum's instructions for writing the setup script. Plain prose on purpose:
/// it must read the same to any harness. `{cloned}` and `{left-out}` are
/// filled by [`setup_prompt`].
pub const SETUP_PROMPT: &str = "raum creates git worktrees of this project so that several \
agents can work on it side by side. A new worktree has to build, test and run without anyone \
doing anything by hand. Write the setup script that makes that true for this project.

What raum has already done when your script runs: `git worktree add`, and then it cloned every \
gitignored path of the project root into the new worktree. The clones are copy-on-write, so \
they cost no disk and are already there — installed dependencies, build output, env files, \
local config.

Carried over this way:
{cloned}

Not carried over, because a copy of it would be broken:
{left-out}

Your script runs once for each new worktree, after that. Its working directory is the new \
worktree. It gets RAUM_WORKTREE_PATH (the new worktree), RAUM_PROJECT_ROOT (the checkout it was \
cloned from), RAUM_BRANCH and RAUM_PROJECT_SLUG in its environment. Standard input is closed and \
it is stopped after five minutes.

Read the project first: lockfiles and package manifests, Makefile / Taskfile / justfile, the \
README and contributor docs, the CI configuration. Find out how its dependencies are installed \
and what else a fresh checkout needs before it runs.

Rules for the script:

1. Only do what is missing. Do not reinstall what was carried over. Recreate what was left out: \
for a Python virtual environment, the project's own install command (`uv sync --frozen` where \
there is a `uv.lock`, `poetry install`, and so on), in every directory that had one.
2. Be fast and cheap on disk. Prefer tools that fill the environment from a shared cache with \
links or clones (uv, pnpm, bun). Never copy large trees.
3. Run unattended: no prompts, safe to run twice, `set -eu`. Before using a tool, check it is \
installed, and fail with one clear line on stderr if it is not.
4. Stay inside the worktree. No sudo, no global installs, no commits, no pushes, no network \
access beyond what installing the project's declared dependencies needs.
5. If two worktrees running at once would collide — a fixed port, one shared local database \
file, a container name — and the project has an obvious per-checkout setting for it (a value in \
a carried-over env file, say), give this worktree its own value, derived from RAUM_BRANCH. If \
there is no obvious setting, leave it alone and say so in your summary.
6. Start with a shebang line. Keep it short and commented where a step is not obvious.";

/// The instructions for one project: [`SETUP_PROMPT`] with the hydration plan
/// filled in. `left_out` pairs a path with why it was not carried over.
#[must_use]
pub fn setup_prompt(cloned: &[String], left_out: &[(String, String)]) -> String {
    /// A monorepo can have hundreds of ignored paths; the agent needs the
    /// shape of the list, not every `__pycache__`.
    const MAX_LISTED: usize = 60;

    let mut cloned_text = String::new();
    for path in cloned.iter().take(MAX_LISTED) {
        let _ = writeln!(cloned_text, "- {path}");
    }
    if cloned.len() > MAX_LISTED {
        let _ = writeln!(cloned_text, "- … and {} more", cloned.len() - MAX_LISTED);
    }
    if cloned.is_empty() {
        cloned_text.push_str("- (nothing: the project root has no gitignored files)\n");
    }

    let mut left_out_text = String::new();
    for (path, reason) in left_out {
        let _ = writeln!(left_out_text, "- {path} ({reason})");
    }
    if left_out.is_empty() {
        left_out_text.push_str("- (nothing)\n");
    }

    SETUP_PROMPT
        .replace("{cloned}", cloned_text.trim_end())
        .replace("{left-out}", left_out_text.trim_end())
}

/// Harnesses with an enforced read-only mode for setup generation.
#[must_use]
pub const fn supports_setup(harness: AgentKind) -> bool {
    matches!(harness, AgentKind::ClaudeCode | AgentKind::Codex)
}

/// The headless setup command and its final-response output mode.
#[must_use]
pub fn render_setup_command(
    harness: AgentKind,
    prompt: &str,
    final_message: &Path,
) -> Option<String> {
    let contract = harness_for(harness)?;
    let deny = contract.secret_deny_flags();
    let mut flags = match harness {
        // `--setting-sources user`: a repository's `.claude/settings.json`
        // could add hooks, which run commands no tool allow-list covers, and
        // `-p` skips the trust prompt an interactive session shows for it.
        AgentKind::ClaudeCode => concat!(
            "--tools 'Read,Glob,Grep' ",
            "--setting-sources user ",
            "--strict-mcp-config --mcp-config '{\"mcpServers\":{}}' ",
            "--output-format json"
        )
        .to_string(),
        // Codex's deny flags are a read-only permission profile, and a
        // `--sandbox` flag would make Codex ignore it (and the deny list):
        // the plain read-only sandbox only stands in when there is none.
        AgentKind::Codex => format!(
            "{}-c 'approval_policy=\"never\"' --output-last-message {}",
            if deny.is_some() {
                ""
            } else {
                "--sandbox read-only "
            },
            shell_single_quote(final_message.to_str()?)
        ),
        AgentKind::OpenCode | AgentKind::Shell => return None,
    };
    // The agent reads the project; where the harness can enforce it, it is
    // kept out of the credential files the same way doppel's looks are.
    // Last on the line: Claude Code's deny rules are a variadic argument.
    if let Some(deny) = deny {
        flags.push(' ');
        flags.push_str(&deny);
    }
    Some(contract.gate_command(&GateRun {
        role: GateRole::Review,
        prompt,
        contract: SETUP_CONTRACT,
        flags: Some(&flags),
        git_dir: "",
        cwd: "",
    }))
}

/// What the agent answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupReply {
    /// The script, ready to be written to disk.
    Script(String),
    /// The project needs nothing beyond hydration.
    NotNeeded,
}

/// Read the answer out of the agent's transcript. Whichever comes last
/// decides — a complete script block or the "not needed" line — so a
/// transcript that quotes the instructions earlier on cannot answer by
/// accident. `None` when there is neither: no answer is not "not needed".
#[must_use]
pub fn parse_setup_reply(output: &str) -> Option<SetupReply> {
    let lines: Vec<&str> = output.lines().collect();
    let is_marker = |line: &str, marker: &str| {
        line.trim_matches(|c: char| c.is_whitespace() || "*`_>-#".contains(c)) == marker
    };
    let last = |marker: &str| lines.iter().rposition(|line| is_marker(line, marker));

    let not_needed = last(NOT_NEEDED);
    let script = last(SCRIPT_END).and_then(|end| {
        let begin = lines[..end]
            .iter()
            .rposition(|line| is_marker(line, SCRIPT_BEGIN))?;
        clean_script(&lines[begin + 1..end]).map(|script| (end, script))
    });

    match (script, not_needed) {
        (Some((end, script)), Some(none_at)) if end > none_at => Some(SetupReply::Script(script)),
        (Some((_, script)), None) => Some(SetupReply::Script(script)),
        (_, Some(_)) => Some(SetupReply::NotNeeded),
        (None, None) => None,
    }
}

/// Turn the lines between the markers into a script: drop a Markdown code
/// fence around it and blank lines at either end, and make sure it starts
/// with a shebang (raum executes hooks directly, not through a shell). `None`
/// when nothing is left.
fn clean_script(lines: &[&str]) -> Option<String> {
    let mut body: Vec<&str> = lines.to_vec();
    let blank = |line: &&str| line.trim().is_empty();
    while body.first().is_some_and(blank) {
        body.remove(0);
    }
    while body.last().is_some_and(blank) {
        body.pop();
    }
    if body
        .first()
        .is_some_and(|l| l.trim_start().starts_with("```"))
        && body.last().is_some_and(|l| l.trim() == "```")
        && body.len() >= 2
    {
        body.remove(0);
        body.pop();
    }
    if body.iter().all(blank) {
        return None;
    }
    let mut script = String::new();
    if !body[0].starts_with("#!") {
        script.push_str("#!/bin/sh\n");
    }
    for line in body {
        script.push_str(line);
        script.push('\n');
    }
    Some(script)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_lists_what_was_carried_over_and_what_was_not() {
        let prompt = setup_prompt(
            &["node_modules".into(), ".env".into()],
            &[(".venv".into(), "Python virtual environment".into())],
        );
        assert!(prompt.contains("- node_modules\n- .env\n"));
        assert!(prompt.contains("- .venv (Python virtual environment)"));
        assert!(!prompt.contains("{cloned}") && !prompt.contains("{left-out}"));
    }

    #[test]
    fn a_long_plan_is_summarised() {
        let cloned: Vec<String> = (0..200).map(|i| format!("pkg{i}/__pycache__")).collect();
        let prompt = setup_prompt(&cloned, &[]);
        assert!(prompt.contains("- … and 140 more"));
        assert!(!prompt.contains("pkg199/"));
    }

    #[test]
    fn the_instructions_never_contain_a_line_that_reads_as_an_answer() {
        let echoed = format!("{}\n\n{SETUP_CONTRACT}", setup_prompt(&[], &[]));
        assert_eq!(parse_setup_reply(&echoed), None);
    }

    #[test]
    fn only_read_only_harnesses_can_generate_setup() {
        let reply = Path::new("/tmp/raum's setup reply");
        for harness in [AgentKind::ClaudeCode, AgentKind::Codex] {
            let cmd = render_setup_command(harness, "write it", reply).unwrap();
            assert!(supports_setup(harness));
            assert!(cmd.contains("write it") && cmd.contains("You are read-only"));
        }
        let claude = render_setup_command(AgentKind::ClaudeCode, "p", reply).unwrap();
        assert!(claude.contains("--tools 'Read,Glob,Grep'"));
        assert!(claude.contains("--setting-sources user"));
        assert!(claude.contains("--strict-mcp-config"));
        assert!(claude.contains("--output-format json"));
        // The credential files are denied through the harness contract,
        // wherever the harness can enforce it.
        for harness in [AgentKind::ClaudeCode, AgentKind::Codex] {
            let contract = harness_for(harness).unwrap();
            let cmd = render_setup_command(harness, "p", reply).unwrap();
            match contract.secret_deny_flags() {
                Some(deny) => {
                    assert!(contract.capabilities().denies_secret_paths);
                    assert!(cmd.contains(&format!(" {deny}")), "{cmd}");
                }
                None => assert!(!contract.capabilities().denies_secret_paths),
            }
        }
        // Claude Code's rules are variadic: nothing may follow them.
        let claude_deny = harness_for(AgentKind::ClaudeCode)
            .unwrap()
            .secret_deny_flags()
            .unwrap();
        assert!(claude.ends_with(&format!(" {claude_deny}")), "{claude}");
        for glob in crate::doppel::secrets::SECRET_PATH_GLOBS {
            assert!(claude.contains(&format!("Read({glob})")), "{glob}");
        }
        // Codex: read-only either way — its deny profile is read-only, and a
        // `--sandbox` flag would make Codex ignore that profile.
        let codex = render_setup_command(AgentKind::Codex, "p", reply).unwrap();
        if harness_for(AgentKind::Codex)
            .unwrap()
            .secret_deny_flags()
            .is_some()
        {
            assert!(!codex.contains("--sandbox"), "{codex}");
            assert!(codex.contains(":read-only"), "{codex}");
        } else {
            assert!(codex.contains("--sandbox read-only"), "{codex}");
        }
        assert!(codex.contains("approval_policy"));
        assert!(codex.contains(&format!(
            "--output-last-message {}",
            shell_single_quote(reply.to_str().unwrap())
        )));
        for harness in [AgentKind::OpenCode, AgentKind::Shell] {
            assert!(!supports_setup(harness));
            assert_eq!(render_setup_command(harness, "p", reply), None);
        }
    }

    #[test]
    fn reads_the_script_between_the_markers() {
        let reply = "Recreates the venv.\n\nRAUM_SETUP_SCRIPT_BEGIN\n#!/usr/bin/env bash\nset -eu\nuv sync --frozen\nRAUM_SETUP_SCRIPT_END\n";
        assert_eq!(
            parse_setup_reply(reply),
            Some(SetupReply::Script(
                "#!/usr/bin/env bash\nset -eu\nuv sync --frozen\n".into()
            ))
        );
    }

    #[test]
    fn tolerates_a_code_fence_decorated_markers_and_a_missing_shebang() {
        let reply =
            "**RAUM_SETUP_SCRIPT_BEGIN**\n```sh\nset -eu\nuv sync\n```\n`RAUM_SETUP_SCRIPT_END`\n";
        assert_eq!(
            parse_setup_reply(reply),
            Some(SetupReply::Script("#!/bin/sh\nset -eu\nuv sync\n".into()))
        );
    }

    #[test]
    fn reads_not_needed() {
        assert_eq!(
            parse_setup_reply("Everything is cloned.\nRAUM_SETUP: NONE\n"),
            Some(SetupReply::NotNeeded)
        );
    }

    #[test]
    fn the_last_answer_decides() {
        let script = "RAUM_SETUP_SCRIPT_BEGIN\n#!/bin/sh\ntrue\nRAUM_SETUP_SCRIPT_END\n";
        assert_eq!(
            parse_setup_reply(&format!("{script}On reflection:\nRAUM_SETUP: NONE\n")),
            Some(SetupReply::NotNeeded)
        );
        assert!(matches!(
            parse_setup_reply(&format!("RAUM_SETUP: NONE\nActually:\n{script}")),
            Some(SetupReply::Script(_))
        ));
    }

    #[test]
    fn no_answer_an_unclosed_or_an_empty_block_is_no_reply() {
        assert_eq!(parse_setup_reply("I looked around."), None);
        assert_eq!(
            parse_setup_reply("RAUM_SETUP_SCRIPT_BEGIN\n#!/bin/sh\ntrue\n"),
            None
        );
        assert_eq!(
            parse_setup_reply("RAUM_SETUP_SCRIPT_BEGIN\n\nRAUM_SETUP_SCRIPT_END\n"),
            None
        );
    }
}
