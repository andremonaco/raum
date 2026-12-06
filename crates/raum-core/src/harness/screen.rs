//! Agent state read off the terminal screen.
//!
//! Hooks tell raum what a harness chose to report. The screen shows what the
//! harness is actually doing: every prompt a user can answer has to be drawn
//! there. So the screen is the one signal no harness can withhold, and the
//! one that corrects itself — a dialog answered in the harness's own TUI
//! leaves the screen, and the next reading says so without anybody having to
//! report it.
//!
//! [`ScreenRules::read`] is a pure function from `(window title, visible
//! text)` to a [`ScreenReading`]. The rules are data: one TOML file per
//! harness under `screen_rules/`, compiled into the binary and replaceable
//! at runtime by a file of the same name in `<config>/screen-rules/` — a
//! harness rewording a dialog is a rule edit, not a release.
//!
//! # Rule grammar
//!
//! ```toml
//! dialog_shown_while_hook_parked = true   # see `ScreenRules`
//! clears_waiting = true
//! dialog_hints = ["esc to cancel"]      # looked for in the last lines only
//!
//! [[rules]]
//! id = "permission_dialog"
//! state = "blocked"            # blocked | working | idle | ignore
//! turn = true                  # working only: the harness's own mark of a
//!                              #   running turn, not just a busy harness
//! region = "bottom:40"         # title | screen | bottom:<n non-empty lines>
//! all = ["…"]                  # every substring present (case-insensitive)
//! any = ["…"]                  # at least one present
//! none = ["…"]                 # none present
//! line_regex = ['…']           # some line matches one of these
//! regex = ['…']                # the whole region matches one of these
//! ```
//!
//! Rules are tried in file order; the first one whose every stated condition
//! holds is the reading, so a `turn` rule goes before any other working rule
//! that can show at the same time. `ignore` ends matching with no reading
//! (menus the user opened themselves).
//!
//! The dialog shapes were cross-checked against herdr's detection manifests
//! (<https://github.com/ogulcancelik/herdr>, Apache-2.0), which solve the
//! same problem the same way.

use std::path::Path;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::agent::AgentKind;

/// What a harness pane is visibly doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenState {
    /// A dialog is waiting for the user.
    Blocked,
    /// A turn is running.
    Working,
    /// The input box is at rest.
    Idle,
}

/// One reading of a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenReading {
    /// A rule matched.
    State {
        state: ScreenState,
        /// Id of the rule that matched — for logs and diagnostics.
        rule: String,
        /// The rule sees the turn itself (Codex's `Working (12s • esc to
        /// interrupt)` line), not only a busy harness: a Codex title spinner
        /// also turns while the harness starts up with the input box at
        /// rest. Only a turn reading may start `Working` on its own.
        turn: bool,
        /// For [`ScreenState::Blocked`]: the question on screen, when one
        /// could be picked out.
        prompt: Option<String>,
    },
    /// Nothing can be concluded: no rule matched, a user menu is open, or
    /// the screen carries a dialog hint no blocker rule recognised. Callers
    /// must not act on this — in particular it never ends a Waiting state.
    Uncertain,
}

impl ScreenReading {
    #[must_use]
    pub fn state(&self) -> Option<ScreenState> {
        match self {
            Self::State { state, .. } => Some(*state),
            Self::Uncertain => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RuleState {
    Blocked,
    Working,
    Idle,
    Ignore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Region {
    Title,
    Screen,
    Bottom(usize),
}

impl Region {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "title" => Ok(Self::Title),
            "screen" => Ok(Self::Screen),
            _ => raw
                .strip_prefix("bottom:")
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|n| *n > 0)
                .map(Self::Bottom)
                .ok_or_else(|| format!("unknown region `{raw}`")),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRules {
    #[serde(default)]
    dialog_shown_while_hook_parked: bool,
    #[serde(default)]
    clears_waiting: bool,
    #[serde(default)]
    dialog_hints: Vec<String>,
    #[serde(default)]
    rules: Vec<RawRule>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    id: String,
    state: RuleState,
    #[serde(default)]
    turn: bool,
    region: String,
    #[serde(default)]
    all: Vec<String>,
    #[serde(default)]
    any: Vec<String>,
    #[serde(default)]
    none: Vec<String>,
    #[serde(default)]
    line_regex: Vec<String>,
    #[serde(default)]
    regex: Vec<String>,
}

#[derive(Debug)]
struct Rule {
    id: String,
    state: RuleState,
    turn: bool,
    region: Region,
    all: Vec<String>,
    any: Vec<String>,
    none: Vec<String>,
    line_regex: Vec<Regex>,
    regex: Vec<Regex>,
}

impl Rule {
    /// `text` is the region as drawn, `lower` its lowercase twin (substring
    /// conditions are case-insensitive; regexes see the original).
    fn matches(&self, text: &str, lower: &str) -> bool {
        self.all.iter().all(|s| lower.contains(s.as_str()))
            && (self.any.is_empty() || self.any.iter().any(|s| lower.contains(s.as_str())))
            && !self.none.iter().any(|s| lower.contains(s.as_str()))
            && (self.line_regex.is_empty()
                || text
                    .lines()
                    .any(|l| self.line_regex.iter().any(|r| r.is_match(l))))
            && (self.regex.is_empty() || self.regex.iter().any(|r| r.is_match(text)))
    }
}

/// The compiled rule set for one harness.
#[derive(Debug)]
pub struct ScreenRules {
    /// The harness draws its own dialog while raum's blocking permission
    /// hook is still parked (Claude Code). Only then does "request parked,
    /// no dialog on screen" prove the request stale; a harness that gates
    /// its dialog on the hook (Codex) shows nothing while raum holds it.
    pub dialog_shown_while_hook_parked: bool,
    /// A non-blocked reading may end a Waiting state. Off for harnesses
    /// whose own event stream already reports both ends (OpenCode).
    pub clears_waiting: bool,
    dialog_hints: Vec<String>,
    rules: Vec<Rule>,
}

const CLAUDE_CODE_RULES: &str = include_str!("screen_rules/claude-code.toml");
const CODEX_RULES: &str = include_str!("screen_rules/codex.toml");
const OPENCODE_RULES: &str = include_str!("screen_rules/opencode.toml");

/// File name (without `.toml`) of a harness's rule set, both for the
/// built-in copy and for a user override in `<config>/screen-rules/`.
#[must_use]
pub fn rules_file_stem(kind: AgentKind) -> Option<&'static str> {
    match kind {
        AgentKind::ClaudeCode => Some("claude-code"),
        AgentKind::Codex => Some("codex"),
        AgentKind::OpenCode => Some("opencode"),
        AgentKind::Shell => None,
    }
}

impl ScreenRules {
    /// Parse and compile a rule file.
    ///
    /// # Errors
    /// A message naming the offending rule when the TOML does not parse, a
    /// region is unknown, a regex does not compile, or `turn` is set on a
    /// rule that is not `working`.
    pub fn parse(source: &str) -> Result<Self, String> {
        let raw: RawRules = toml::from_str(source).map_err(|e| e.to_string())?;
        let lower = |v: Vec<String>| v.into_iter().map(|s| s.to_lowercase()).collect::<Vec<_>>();
        let mut rules = Vec::with_capacity(raw.rules.len());
        for r in raw.rules {
            if r.turn && r.state != RuleState::Working {
                return Err(format!("rule `{}`: `turn` needs state = \"working\"", r.id));
            }
            let compile = |patterns: &[String]| {
                patterns
                    .iter()
                    .map(|p| Regex::new(p).map_err(|e| format!("rule `{}`: {e}", r.id)))
                    .collect::<Result<Vec<_>, _>>()
            };
            rules.push(Rule {
                region: Region::parse(&r.region).map_err(|e| format!("rule `{}`: {e}", r.id))?,
                line_regex: compile(&r.line_regex)?,
                regex: compile(&r.regex)?,
                id: r.id,
                state: r.state,
                turn: r.turn,
                all: lower(r.all),
                any: lower(r.any),
                none: lower(r.none),
            });
        }
        Ok(Self {
            dialog_shown_while_hook_parked: raw.dialog_shown_while_hook_parked,
            clears_waiting: raw.clears_waiting,
            dialog_hints: lower(raw.dialog_hints),
            rules,
        })
    }

    /// The rules compiled into the binary for `kind`. `None` for shells.
    #[must_use]
    pub fn builtin(kind: AgentKind) -> Option<Self> {
        let source = match kind {
            AgentKind::ClaudeCode => CLAUDE_CODE_RULES,
            AgentKind::Codex => CODEX_RULES,
            AgentKind::OpenCode => OPENCODE_RULES,
            AgentKind::Shell => return None,
        };
        // The built-in files are covered by `builtin_rules_compile`.
        Self::parse(source).ok()
    }

    /// The rules for `kind`: `<dir>/<harness>.toml` when that file exists
    /// and compiles, the built-in set otherwise. A broken override is
    /// reported and ignored rather than leaving the harness with no rules.
    #[must_use]
    pub fn load(kind: AgentKind, override_dir: &Path) -> Option<Self> {
        let stem = rules_file_stem(kind)?;
        let path = override_dir.join(format!("{stem}.toml"));
        if let Ok(source) = std::fs::read_to_string(&path) {
            match Self::parse(&source) {
                Ok(rules) => {
                    tracing::info!(path = %path.display(), "screen rules: using override");
                    return Some(rules);
                }
                Err(error) => tracing::warn!(
                    path = %path.display(),
                    %error,
                    "screen rules: override does not compile; using built-in rules",
                ),
            }
        }
        Self::builtin(kind)
    }

    /// Read one pane. `title` is the window title the harness set (may be
    /// empty), `screen` the visible text, one line per row.
    #[must_use]
    pub fn read(&self, title: &str, screen: &str) -> ScreenReading {
        let screen = screen.trim_end();
        let title = title.trim();
        let title_lower = title.to_lowercase();
        let screen_lower = screen.to_lowercase();
        for rule in &self.rules {
            let hit = match rule.region {
                Region::Title => rule.matches(title, &title_lower),
                Region::Screen => rule.matches(screen, &screen_lower),
                Region::Bottom(n) => {
                    let text = bottom_lines(screen, n);
                    rule.matches(&text, &text.to_lowercase())
                }
            };
            if !hit {
                continue;
            }
            let state = match rule.state {
                RuleState::Ignore => return ScreenReading::Uncertain,
                RuleState::Blocked => ScreenState::Blocked,
                RuleState::Working => ScreenState::Working,
                RuleState::Idle => ScreenState::Idle,
            };
            // A dialog hint with no blocker rule claiming it is a dialog
            // this rule set does not know. Saying "working" or "idle" over
            // it would end a Waiting state that is still true.
            if state != ScreenState::Blocked {
                let footer = bottom_lines(&screen_lower, HINT_LINES);
                if self
                    .dialog_hints
                    .iter()
                    .any(|h| footer.contains(h.as_str()))
                {
                    return ScreenReading::Uncertain;
                }
            }
            return ScreenReading::State {
                state,
                rule: rule.id.clone(),
                turn: rule.turn,
                prompt: (state == ScreenState::Blocked)
                    .then(|| prompt_line(screen))
                    .flatten(),
            };
        }
        ScreenReading::Uncertain
    }
}

/// How far up from the bottom a dialog hint counts. Dialogs sit at the
/// bottom of the screen; the same words further up are conversation text.
const HINT_LINES: usize = 15;

/// The last `n` non-empty lines of `screen`, in order.
fn bottom_lines(screen: &str, n: usize) -> String {
    let mut lines: Vec<&str> = screen
        .lines()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(n)
        .collect();
    lines.reverse();
    lines.join("\n")
}

/// Longest question a notification will carry.
const PROMPT_MAX_CHARS: usize = 120;

/// The question a dialog asks: the lowest line on screen ending in `?`.
fn prompt_line(screen: &str) -> Option<String> {
    let line = screen
        .lines()
        .rev()
        .map(|l| {
            l.trim()
                .trim_matches(|c| matches!(c, '│' | '┃' | '|'))
                .trim()
        })
        .find(|l| l.ends_with('?') && l.chars().count() > 3)?;
    let mut out: String = line.chars().take(PROMPT_MAX_CHARS).collect();
    if line.chars().count() > PROMPT_MAX_CHARS {
        out.push('…');
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(kind: AgentKind) -> ScreenRules {
        ScreenRules::builtin(kind).expect("built-in rules")
    }

    fn state(kind: AgentKind, title: &str, screen: &str) -> Option<ScreenState> {
        rules(kind).read(title, screen).state()
    }

    #[test]
    fn builtin_rules_compile() {
        for (kind, source) in [
            (AgentKind::ClaudeCode, CLAUDE_CODE_RULES),
            (AgentKind::Codex, CODEX_RULES),
            (AgentKind::OpenCode, OPENCODE_RULES),
        ] {
            let parsed = ScreenRules::parse(source);
            assert!(parsed.is_ok(), "{kind:?}: {:?}", parsed.err());
            assert!(rules_file_stem(kind).is_some());
        }
        assert!(ScreenRules::builtin(AgentKind::Shell).is_none());
    }

    /// Captured from Claude Code 2.1.333 (`tmux capture-pane -p`).
    const CLAUDE_BASH_DIALOG: &str = "\
  Running osascript to return 1
  ⎿  $ osascript -e 'return 1'

────────────────────────────────────────────────────────
 Bash command
 Tip: auto mode handles these prompts for you — choose \"switch to auto mode\" below

 Run osascript to return 1
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 osascript -e 'return 1'
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 This command requires approval

 Do you want to proceed?
 ❯ 1. Yes
   2. Yes, and don’t ask again for: osascript *
   3. Yes, and switch to auto mode · auto mode handles these prompts for you
   4. No

 Esc to cancel · Tab to amend
";

    /// Captured from Claude Code 2.1.333: the folder-trust dialog.
    const CLAUDE_TRUST_DIALOG: &str = "\
 Accessing workspace:

 /tmp/project

 Quick safety check: Is this a project you created or one you trust?

 ❯ No, exit
   Yes, I trust this folder

 Enter to confirm · Esc to cancel
";

    /// Captured from Claude Code 2.1.333 right after Esc on a permission
    /// dialog.
    const CLAUDE_AFTER_ESC: &str = "\
  ⎿  Interrupted · What should Claude do instead?

────────────────────────────────────────────────────────
❯ 
────────────────────────────────────────────────────────
  ➜  dialog-probe [Haiku 5.5]
  ⏸ manual mode on
";

    const CLAUDE_IDLE: &str = "\
⏺ Done. Both tests pass.

✻ Baked for 22m 29s · done 11:52 AM

────────────────────────────────────────────────────────
❯ 
────────────────────────────────────────────────────────
  ➜  raum [Fable 5.2]
  ⏵⏵ auto mode on (shift+tab to cycle)
";

    const CLAUDE_WORKING: &str = "\
⏺ Running 1 shell command…

● Gallivanting… (17m 59s · ↓ 110.9k tokens)

────────────────────────────────────────────────────────
❯ 
────────────────────────────────────────────────────────
";

    #[test]
    fn claude_permission_dialog_is_blocked_whatever_the_title_says() {
        for title in ["⠙ Fixing tests", "✳ Fixing tests", ""] {
            let reading = rules(AgentKind::ClaudeCode).read(title, CLAUDE_BASH_DIALOG);
            assert_eq!(
                reading.state(),
                Some(ScreenState::Blocked),
                "title {title:?}"
            );
            let ScreenReading::State { rule, prompt, .. } = reading else {
                unreachable!()
            };
            assert_eq!(rule, "permission_dialog");
            assert_eq!(prompt.as_deref(), Some("Do you want to proceed?"));
        }
    }

    #[test]
    fn claude_edit_dialog_with_cursor_moved_is_blocked() {
        let screen = "\
 Edit file src/main.rs

 Do you want to make this edit to main.rs?
   1. Yes
 ❯ 2. Yes, allow all edits during this session (shift+tab)
   3. No

 Esc to cancel · Tab to amend
";
        assert_eq!(
            state(AgentKind::ClaudeCode, "⠹ x", screen),
            Some(ScreenState::Blocked)
        );
    }

    #[test]
    fn claude_real_captures_read_as_expected() {
        let r = rules(AgentKind::ClaudeCode);
        let trust = r.read("✳ Claude Code", CLAUDE_TRUST_DIALOG);
        assert!(
            matches!(&trust, ScreenReading::State { state: ScreenState::Blocked, rule, .. } if rule == "form_dialog"),
            "{trust:?}"
        );
        assert_eq!(
            r.read("✳ Touch probe-file.txt", CLAUDE_AFTER_ESC).state(),
            Some(ScreenState::Idle)
        );
    }

    #[test]
    fn claude_question_form_is_blocked() {
        let screen = "\
 Which database should we use?

 ❯ 1. Postgres
   2. SQLite

 Enter to select · ↑/↓ to navigate · Esc to cancel
";
        assert_eq!(
            state(AgentKind::ClaudeCode, "✳ x", screen),
            Some(ScreenState::Blocked)
        );
    }

    #[test]
    fn claude_working_and_idle_are_told_apart() {
        // Claude Code 2.1.333 keeps the "✳ <name>" title while it works, so
        // the status line decides, not the title.
        for title in ["✳ Fixing tests", "⠋ Fixing tests", "host.local"] {
            assert_eq!(
                state(AgentKind::ClaudeCode, title, CLAUDE_WORKING),
                Some(ScreenState::Working),
                "title {title:?}"
            );
        }
        // A finished turn's summary line ("✻ Baked for … · done") is not a
        // live status line.
        for title in ["✳ Fixing tests", ""] {
            assert_eq!(
                state(AgentKind::ClaudeCode, title, CLAUDE_IDLE),
                Some(ScreenState::Idle),
                "title {title:?}"
            );
        }
        let background = "✻ Waiting for 3 background agents to finish\n────\n❯ \n────\n";
        assert_eq!(
            state(AgentKind::ClaudeCode, "✳ x", background),
            Some(ScreenState::Working)
        );
    }

    /// A dialog raum's blocker rules do not recognise must not read as
    /// working or idle — that reading would end a Waiting state that is
    /// still true.
    #[test]
    fn unknown_dialog_is_uncertain_not_idle() {
        let reworded = "\
 Run this command?
 ❯ Approve
   Reject

 Esc to cancel
";
        assert_eq!(
            rules(AgentKind::ClaudeCode).read("✳ x", reworded),
            ScreenReading::Uncertain
        );
        assert_eq!(
            rules(AgentKind::ClaudeCode).read("⠋ x", reworded),
            ScreenReading::Uncertain
        );
    }

    #[test]
    fn user_opened_menu_is_not_a_blocker() {
        let picker = "\
 Select model
 ❯ 1. Default
   2. Opus

 Enter to confirm · Esc to cancel
";
        assert_eq!(
            rules(AgentKind::ClaudeCode).read("✳ x", picker),
            ScreenReading::Uncertain
        );
    }

    #[test]
    fn codex_readings() {
        assert_eq!(
            state(AgentKind::Codex, "Action Required · raum", "anything"),
            Some(ScreenState::Blocked)
        );
        let prompt = "\
  Would you like to run the following command?

  $ cargo test

› 1. Yes, proceed (y)
  2. No, and tell Codex what to do differently (esc)

  Press enter to confirm or esc to cancel
";
        assert_eq!(
            state(AgentKind::Codex, "raum", prompt),
            Some(ScreenState::Blocked)
        );
        let working = "• Working (12s • esc to interrupt)\n\n› \n";
        assert_eq!(
            state(AgentKind::Codex, "raum", working),
            Some(ScreenState::Working)
        );
        assert_eq!(
            state(AgentKind::Codex, "⠹ raum", "› \n"),
            Some(ScreenState::Working)
        );
        assert_eq!(
            state(
                AgentKind::Codex,
                "Braille ⠹ example",
                "`Working (12s • esc to interrupt)`\n› "
            ),
            None
        );
        // A bare title is not evidence of idle (tmux defaults it to the
        // host name), so a resting Codex pane yields no reading.
        assert_eq!(state(AgentKind::Codex, "host.local", "› \n"), None);
    }

    #[test]
    fn codex_turn_is_the_timer_not_the_title_spinner() {
        let r = rules(AgentKind::Codex);
        let turn =
            |reading: ScreenReading| matches!(reading, ScreenReading::State { turn: true, .. });
        // Codex 0.174 spins its title for about two seconds after start-up,
        // over an input box at rest (captured from a fresh pane).
        let startup = "\
────────────────────────────────────────
› Ask Codex to do anything
────────────────────────────────────────
  gpt-5 high fast · ~/code/raum
  ← for agents · ? for shortcuts
";
        let reading = r.read("⠴ raum", startup);
        assert_eq!(reading.state(), Some(ScreenState::Working));
        assert!(!turn(reading));
        // The timer is the turn, whatever the title shows.
        let working = "• Working (12s • esc to interrupt)\n\n› \n";
        for title in ["⠹ raum", "raum"] {
            assert!(turn(r.read(title, working)), "title {title:?}");
        }
    }

    #[test]
    fn opencode_blocker_is_seen_but_never_clears_waiting() {
        let r = rules(AgentKind::OpenCode);
        assert!(!r.clears_waiting);
        assert_eq!(
            r.read("OpenCode", "△ Permission required\n  bash: rm x\n")
                .state(),
            Some(ScreenState::Blocked)
        );
    }

    #[test]
    fn harness_profiles() {
        assert!(rules(AgentKind::ClaudeCode).dialog_shown_while_hook_parked);
        assert!(rules(AgentKind::ClaudeCode).clears_waiting);
        assert!(!rules(AgentKind::Codex).dialog_shown_while_hook_parked);
    }

    #[test]
    fn override_file_replaces_builtin_and_a_broken_one_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("codex.toml");
        std::fs::write(
            &path,
            "clears_waiting = true\n[[rules]]\nid = \"x\"\nstate = \"blocked\"\nregion = \"screen\"\nall = [\"approve now\"]\n",
        )
        .unwrap();
        let custom = ScreenRules::load(AgentKind::Codex, dir.path()).unwrap();
        assert_eq!(
            custom.read("", "Approve NOW").state(),
            Some(ScreenState::Blocked)
        );
        std::fs::write(
            &path,
            "[[rules]]\nid = \"x\"\nstate = \"blocked\"\nregion = \"nowhere\"\n",
        )
        .unwrap();
        let fallback = ScreenRules::load(AgentKind::Codex, dir.path()).unwrap();
        assert_eq!(
            fallback.read("Action Required", "").state(),
            Some(ScreenState::Blocked)
        );
    }

    #[test]
    fn bad_rules_are_rejected_with_the_rule_named() {
        let err = ScreenRules::parse(
            "[[rules]]\nid = \"broken\"\nstate = \"idle\"\nregion = \"title\"\nregex = ['(']\n",
        )
        .unwrap_err();
        assert!(err.contains("broken"), "{err}");
        assert!(
            ScreenRules::parse("[[rules]]\nid = \"a\"\nstate = \"nope\"\nregion = \"title\"\n")
                .is_err()
        );
        let err = ScreenRules::parse(
            "[[rules]]\nid = \"dialog\"\nstate = \"blocked\"\nturn = true\nregion = \"title\"\n",
        )
        .unwrap_err();
        assert!(err.contains("dialog") && err.contains("turn"), "{err}");
    }
}
