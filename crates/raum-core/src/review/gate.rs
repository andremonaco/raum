//! Pull-request review gate: the pure half.
//!
//! When a worktree's branch gets a pull request, raum runs every configured
//! [`GateReviewer`] headless against it and only lets the PR merge once they
//! have all passed. This module owns what can be decided without a process or
//! a network: which harness a reviewer runs on, what it is told, how that
//! harness is invoked non-interactively, and how the verdict is read back out
//! of the transcript. The orchestration (when to run, state, GitHub status)
//! lives in `src-tauri/src/commands/github/review_gate.rs`.
//!
//! **Harness-agnostic by construction.** A reviewer is a role
//! ([`GateRole::Ship`] or [`GateRole::Review`]), not a harness feature. raum
//! owns the instructions ([`SHIP_PROMPT`], [`REVIEW_PROMPT`]) and passes them
//! as the prompt itself, so nothing depends on a slash command or skill that
//! only one harness ships. What differs per harness is confined to two small
//! tables here: the headless entry point ([`render_gate_command`]) and the
//! permissions an unattended run needs ([`default_flags`]). Supporting another
//! harness means one more arm in each.
//!
//! The verdict travels in-band, for the same reason: no harness-specific
//! structured output. Every run is told to end with one marker line,
//! [`VERDICT_MARKER`]` PASS` or `… FAIL`, and the gate reads the last one. No
//! marker is not a pass: a gate that opens when the reviewer forgot to answer
//! is not a gate.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::agent::AgentKind;
use crate::config::{GateReviewer, GateRole};
use crate::harness::launch::shell_single_quote;

/// Prefix of the line a reviewer ends its reply with.
pub const VERDICT_MARKER: &str = "RAUM_GATE:";

/// Harnesses a reviewer can run on, in the order "automatic" prefers them.
pub const GATE_HARNESSES: [AgentKind; 3] =
    [AgentKind::ClaudeCode, AgentKind::Codex, AgentKind::OpenCode];

/// What every reviewer is told on top of its own prompt. Sent as an appended
/// system prompt where the harness has one (so a custom slash-command prompt
/// stays a bare slash command) and as a prompt suffix elsewhere.
pub const GATE_CONTRACT: &str = "You are running unattended as raum's automated pull-request \
review gate. Nobody can answer questions, so never ask and never wait for input. Never merge \
the pull request and never close it. Do not keep watching CI or the pull request once your \
review is done (and any fixes you made are pushed) — finish. End your reply with a short \
summary of what you found, followed by a final line that is exactly `RAUM_GATE: PASS` if the \
pull request is safe to merge as it now stands, or `RAUM_GATE: FAIL` if blocking problems \
remain.";

/// raum's ship routine — the built-in instructions of a [`GateRole::Ship`]
/// reviewer. Plain prose on purpose: it must read the same to any harness.
pub const SHIP_PROMPT: &str = "Ship pull request #{number} \"{title}\" ({branch} into {base}, \
{url}). You are in a checkout of {branch}.

1. Understand the change. Run `git fetch origin {base}`, then read \
`git log origin/{base}..HEAD` and `git diff origin/{base}...HEAD`, and read the code around \
what changed. Read the project's own rules for contributors (AGENTS.md, CLAUDE.md, \
CONTRIBUTING.md) if present and hold the change to them.
2. Review it. Look for correctness bugs, regressions, security problems, broken project rules \
and missing tests for new behaviour. Ignore style the project's formatter would settle, and \
ignore anything the pull request did not touch.
3. Fix what is really wrong. For each problem you are confident about, make the smallest \
change that fixes it. Do not refactor, rename or reformat beyond that, and do not touch \
unrelated work. If the working tree has uncommitted changes that are not yours, leave them \
alone and do not commit them.
4. Verify. If you are permitted to run the project's fast checks (lint, typecheck, the tests \
near your change), run them and fix what you broke. If you are not permitted, say so instead \
of guessing.
5. Publish. Commit your fixes with clear messages and `git push` them to {branch}. Never \
force-push, never rebase or amend commits that are already pushed, never merge.
6. Report: what you found, what you fixed, and what is still open. A problem you found but \
could not fix is blocking unless it is clearly minor.";

/// The built-in instructions of a [`GateRole::Review`] reviewer: the same
/// read, without the hands.
pub const REVIEW_PROMPT: &str = "Review pull request #{number} \"{title}\" ({branch} into \
{base}, {url}). You are in a checkout of {branch}. This is a read-only review: do not modify, \
create or delete any file, and do not commit or push.

1. Understand the change. Read `git log origin/{base}..HEAD` and \
`git diff origin/{base}...HEAD`, and read the code around what changed. Read the project's \
own rules for contributors (AGENTS.md, CLAUDE.md, CONTRIBUTING.md) if present and hold the \
change to them.
2. Look for correctness bugs, regressions, security problems, broken project rules and \
missing tests for new behaviour. Ignore style the project's formatter would settle, and \
ignore anything the pull request did not touch.
3. Report your findings ordered by severity, each with a file:line reference and a one-line \
reason. Say plainly which of them block the merge.";

/// A reviewer's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GateVerdict {
    Pass,
    Fail,
}

/// The pull request a reviewer is pointed at; fills the placeholders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GatePromptVars<'a> {
    pub number: u64,
    pub title: &'a str,
    pub url: &'a str,
    pub branch: &'a str,
    pub base: &'a str,
    /// Absolute path of the repository's shared `.git` directory. A linked
    /// worktree keeps its index and refs there, outside the checkout, so a
    /// sandboxed harness has to be granted it to commit (`{git-dir}` in
    /// flags).
    pub git_dir: &'a str,
}

/// Substitute `{number}`, `{title}`, `{url}`, `{branch}` and `{base}`. Unknown
/// braces are left alone — prompts are prose and may contain their own.
#[must_use]
pub fn expand_prompt(prompt: &str, vars: &GatePromptVars<'_>) -> String {
    prompt
        .replace("{number}", &vars.number.to_string())
        .replace("{title}", vars.title)
        .replace("{url}", vars.url)
        .replace("{branch}", vars.branch)
        .replace("{base}", vars.base)
}

/// The instructions `reviewer` runs with: its own prompt, or raum's built-in
/// one for its role.
#[must_use]
pub fn reviewer_prompt(reviewer: &GateReviewer) -> &str {
    let custom = reviewer.prompt.trim();
    if !custom.is_empty() {
        return custom;
    }
    match reviewer.role {
        GateRole::Ship => SHIP_PROMPT,
        GateRole::Review => REVIEW_PROMPT,
    }
}

/// The permissions an unattended `role` needs on `harness`, as flags for its
/// headless entry point. Least privilege for the job:
///
/// * **Ship** may edit, run `git` and `gh`, and reach the network to push —
///   but not merge, and not run arbitrary commands.
/// * **Review** only reads.
///
/// OpenCode takes its permissions from the user's own `opencode.json`, not
/// from flags, so it gets none here.
#[must_use]
pub fn default_flags(harness: AgentKind, role: GateRole) -> &'static str {
    match (harness, role) {
        (AgentKind::ClaudeCode, GateRole::Ship) => {
            "--permission-mode acceptEdits --allowedTools \"Bash(git:*),Bash(gh:*)\" \
             --disallowedTools \"Bash(gh pr merge:*)\""
        }
        (AgentKind::ClaudeCode, GateRole::Review) => {
            "--allowedTools \"Bash(git log:*),Bash(git diff:*),Bash(git show:*),\
             Bash(git status:*),Bash(gh pr view:*),Bash(gh pr diff:*)\" \
             --disallowedTools \"Edit,Write,NotebookEdit\""
        }
        (AgentKind::Codex, GateRole::Ship) => {
            "--sandbox workspace-write --add-dir {git-dir} \
             -c sandbox_workspace_write.network_access=true"
        }
        (AgentKind::Codex, GateRole::Review) => "--sandbox read-only",
        (AgentKind::OpenCode | AgentKind::Shell, _) => "",
    }
}

/// Decide which harness each reviewer runs on. An explicit choice stands
/// (even when that harness is not installed — the run then fails loudly
/// instead of silently reviewing with something else). An automatic reviewer
/// takes the first installed harness no earlier reviewer of this run uses, so
/// a second opinion really is a second model when the user has two; with only
/// one installed, everything runs on that one. `None` only when nothing is
/// installed at all.
#[must_use]
pub fn resolve_harnesses(
    reviewers: &[&GateReviewer],
    installed: &[AgentKind],
) -> Vec<Option<AgentKind>> {
    let mut used: Vec<AgentKind> = Vec::new();
    reviewers
        .iter()
        .map(|reviewer| {
            let pick = reviewer.harness.or_else(|| {
                installed
                    .iter()
                    .find(|kind| !used.contains(kind))
                    .or(installed.first())
                    .copied()
            });
            if let Some(kind) = pick {
                used.push(kind);
            }
            pick
        })
        .collect()
}

/// The `sh -c` command line that runs `reviewer` headless on `harness`, or
/// `None` when there is nothing to run (disabled, or the shell "harness").
///
/// * Claude Code — `claude -p '<prompt>' --append-system-prompt '<contract>' <flags>`
/// * Codex — `codex exec <flags> '<prompt + contract>'`
/// * OpenCode — `opencode run <flags> '<prompt + contract>'`
///
/// `flags` is spliced in unquoted on purpose: it is a shell string, exactly
/// like the per-harness flags in Settings → Harnesses. Only `{git-dir}` is
/// substituted in it, shell-quoted.
#[must_use]
pub fn render_gate_command(
    reviewer: &GateReviewer,
    harness: AgentKind,
    vars: &GatePromptVars<'_>,
) -> Option<String> {
    if !reviewer.is_runnable() {
        return None;
    }
    let prompt = expand_prompt(reviewer_prompt(reviewer), vars);
    let flags = reviewer
        .flags
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .unwrap_or_else(|| default_flags(harness, reviewer.role))
        .replace("{git-dir}", &shell_single_quote(vars.git_dir));
    render_headless_command(harness, &prompt, GATE_CONTRACT, &flags)
}

/// The `sh -c` command line that runs `prompt` unattended on `harness`, or
/// `None` for the shell "harness". The one place that knows each harness's
/// headless entry point — the review gate and the worktree setup writer
/// ([`crate::worktree_setup`]) both go through it.
///
/// `contract` is what the run is told on top of its prompt: an appended system
/// prompt where the harness has one, a prompt suffix elsewhere. `flags` is
/// spliced in unquoted: it is a shell string.
#[must_use]
pub fn render_headless_command(
    harness: AgentKind,
    prompt: &str,
    contract: &str,
    flags: &str,
) -> Option<String> {
    let with_contract = || shell_single_quote(&format!("{prompt}\n\n{contract}"));

    let mut cmd = String::new();
    match harness {
        AgentKind::ClaudeCode => {
            let _ = write!(
                cmd,
                "claude -p {} --append-system-prompt {}",
                shell_single_quote(prompt),
                shell_single_quote(contract)
            );
            if !flags.is_empty() {
                let _ = write!(cmd, " {flags}");
            }
        }
        AgentKind::Codex | AgentKind::OpenCode => {
            cmd.push_str(if harness == AgentKind::Codex {
                "codex exec"
            } else {
                "opencode run"
            });
            if !flags.is_empty() {
                let _ = write!(cmd, " {flags}");
            }
            let _ = write!(cmd, " {}", with_contract());
        }
        AgentKind::Shell => return None,
    }
    Some(cmd)
}

/// Read the verdict out of a reviewer's transcript: the *last* marker line
/// wins, so a reviewer quoting the contract back earlier on cannot decide the
/// outcome by accident. Markdown decoration around the line (`**…**`,
/// backticks, a list dash) is tolerated; anything but `PASS` / `FAIL` after
/// the marker is not a verdict.
#[must_use]
pub fn parse_verdict(output: &str) -> Option<GateVerdict> {
    output.lines().rev().find_map(|line| {
        let line = line.trim_matches(|c: char| c.is_whitespace() || "*`_>-#".contains(c));
        let rest = line.strip_prefix(VERDICT_MARKER)?;
        let word = rest.trim_matches(|c: char| c.is_whitespace() || "*`_.".contains(c));
        if word.eq_ignore_ascii_case("PASS") {
            Some(GateVerdict::Pass)
        } else if word.eq_ignore_ascii_case("FAIL") {
            Some(GateVerdict::Fail)
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reviewer(role: GateRole, prompt: &str, flags: Option<&str>) -> GateReviewer {
        GateReviewer {
            id: "r".to_string(),
            label: "R".to_string(),
            role,
            harness: None,
            prompt: prompt.to_string(),
            flags: flags.map(str::to_string),
            enabled: true,
        }
    }

    const VARS: GatePromptVars<'static> = GatePromptVars {
        number: 42,
        title: "Fix it",
        url: "https://github.com/a/b/pull/42",
        branch: "feat/x",
        base: "main",
        git_dir: "/repo/.git",
    };

    #[test]
    fn expands_known_placeholders_only() {
        assert_eq!(
            expand_prompt("#{number} {branch}->{base} {other}", &VARS),
            "#42 feat/x->main {other}"
        );
    }

    /// The whole point: one set of instructions, every harness. The built-in
    /// prompts must reach each harness as text, never as a harness feature.
    #[test]
    fn every_harness_gets_the_same_built_in_instructions() {
        for role in [GateRole::Ship, GateRole::Review] {
            let expected = expand_prompt(reviewer_prompt(&reviewer(role, "", None)), &VARS);
            let first_line = expected.lines().next().unwrap();
            for harness in GATE_HARNESSES {
                let cmd = render_gate_command(&reviewer(role, "", None), harness, &VARS).unwrap();
                assert!(cmd.contains(first_line), "{harness:?} {role:?}: {cmd}");
                assert!(cmd.contains("RAUM_GATE: PASS"), "{harness:?} {role:?}");
                assert!(!cmd.contains("{number}"), "placeholders must be filled");
            }
        }
        assert!(!SHIP_PROMPT.starts_with('/') && !REVIEW_PROMPT.starts_with('/'));
    }

    #[test]
    fn each_harness_has_its_own_headless_entry_point() {
        let r = reviewer(GateRole::Review, "look", Some("--x"));
        let claude = render_gate_command(&r, AgentKind::ClaudeCode, &VARS).unwrap();
        assert!(claude.starts_with("claude -p 'look' --append-system-prompt '"));
        assert!(claude.ends_with(" --x"));
        let codex = render_gate_command(&r, AgentKind::Codex, &VARS).unwrap();
        assert!(codex.starts_with("codex exec --x 'look\n\nYou are running"));
        let opencode = render_gate_command(&r, AgentKind::OpenCode, &VARS).unwrap();
        assert!(opencode.starts_with("opencode run --x 'look\n\n"));
    }

    #[test]
    fn built_in_permissions_follow_the_role() {
        let ship = reviewer(GateRole::Ship, "", None);
        let review = reviewer(GateRole::Review, "", None);

        let claude = render_gate_command(&ship, AgentKind::ClaudeCode, &VARS).unwrap();
        assert!(claude.contains("--permission-mode acceptEdits"));
        assert!(claude.contains("Bash(gh pr merge:*)"), "merge stays denied");
        let claude = render_gate_command(&review, AgentKind::ClaudeCode, &VARS).unwrap();
        assert!(!claude.contains("acceptEdits"));
        assert!(claude.contains("--disallowedTools \"Edit,Write"));

        // A linked worktree's git dir is outside the checkout: without it a
        // sandboxed Codex could edit but never commit.
        let codex = render_gate_command(&ship, AgentKind::Codex, &VARS).unwrap();
        assert!(codex.contains("--sandbox workspace-write --add-dir '/repo/.git'"));
        assert!(codex.contains("network_access=true"));
        let codex = render_gate_command(&review, AgentKind::Codex, &VARS).unwrap();
        assert!(codex.starts_with("codex exec --sandbox read-only '"));

        // OpenCode has no permission flags; nothing is invented for it.
        let opencode = render_gate_command(&ship, AgentKind::OpenCode, &VARS).unwrap();
        assert!(opencode.starts_with("opencode run 'Ship pull request #42"));
    }

    #[test]
    fn custom_prompt_and_flags_replace_the_built_ins() {
        let r = reviewer(GateRole::Ship, "/my-ship", Some("--model x"));
        let cmd = render_gate_command(&r, AgentKind::ClaudeCode, &VARS).unwrap();
        assert!(cmd.starts_with("claude -p '/my-ship' --append-system-prompt '"));
        assert!(cmd.ends_with(" --model x"));
        assert!(!cmd.contains("acceptEdits"));
    }

    #[test]
    fn prompt_quotes_cannot_break_out_of_the_shell_string() {
        let r = reviewer(GateRole::Review, "it's; rm -rf /", None);
        let cmd = render_gate_command(&r, AgentKind::OpenCode, &VARS).unwrap();
        assert!(cmd.starts_with(r"opencode run 'it'\''s; rm -rf /"));
    }

    #[test]
    fn nothing_to_run_renders_nothing() {
        let r = reviewer(GateRole::Review, "x", None);
        assert!(render_gate_command(&r, AgentKind::Shell, &VARS).is_none());
        let mut off = r.clone();
        off.enabled = false;
        assert!(render_gate_command(&off, AgentKind::Codex, &VARS).is_none());
    }

    #[test]
    fn automatic_reviewers_spread_over_the_installed_harnesses() {
        use AgentKind::{ClaudeCode, Codex, OpenCode};
        let auto = reviewer(GateRole::Ship, "", None);
        let two = [&auto, &auto];

        // Two installed: the second opinion is a second harness.
        assert_eq!(
            resolve_harnesses(&two, &[ClaudeCode, Codex]),
            [Some(ClaudeCode), Some(Codex)]
        );
        // Whatever the user has works — including only one, or only OpenCode.
        assert_eq!(
            resolve_harnesses(&two, &[Codex]),
            [Some(Codex), Some(Codex)]
        );
        assert_eq!(
            resolve_harnesses(&two, &[OpenCode]),
            [Some(OpenCode), Some(OpenCode)]
        );
        // Nothing installed: nothing to run on.
        assert_eq!(resolve_harnesses(&two, &[]), [None, None]);
    }

    #[test]
    fn a_pinned_harness_stands_and_automatic_ones_avoid_it() {
        use AgentKind::{ClaudeCode, Codex};
        let auto = reviewer(GateRole::Ship, "", None);
        let mut pinned = reviewer(GateRole::Review, "", None);
        pinned.harness = Some(ClaudeCode);

        assert_eq!(
            resolve_harnesses(&[&pinned, &auto], &[ClaudeCode, Codex]),
            [Some(ClaudeCode), Some(Codex)]
        );
        // Pinned to something missing: kept, so the run fails visibly.
        assert_eq!(resolve_harnesses(&[&pinned], &[Codex]), [Some(ClaudeCode)]);
    }

    #[test]
    fn last_marker_line_wins() {
        let out = "end with RAUM_GATE: PASS or FAIL\nfindings…\nRAUM_GATE: FAIL\n";
        assert_eq!(parse_verdict(out), Some(GateVerdict::Fail));
        assert_eq!(
            parse_verdict("RAUM_GATE: FAIL\nfixed it\nRAUM_GATE: PASS"),
            Some(GateVerdict::Pass)
        );
    }

    #[test]
    fn tolerates_markdown_and_case() {
        assert_eq!(
            parse_verdict("**RAUM_GATE: PASS**"),
            Some(GateVerdict::Pass)
        );
        assert_eq!(
            parse_verdict("- `RAUM_GATE: fail`."),
            Some(GateVerdict::Fail)
        );
    }

    #[test]
    fn no_marker_or_a_vague_one_is_no_verdict() {
        assert_eq!(parse_verdict("looks good to me"), None);
        assert_eq!(parse_verdict("RAUM_GATE: PASS with caveats"), None);
        assert_eq!(parse_verdict(""), None);
    }
}
