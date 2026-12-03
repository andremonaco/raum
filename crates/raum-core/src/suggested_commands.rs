//! Shell commands an agent's reply hands to its user to run.
//!
//! Agents often end a turn with "run this yourself": Claude Code is told to
//! suggest `! <command>` (its in-prompt shell escape), and every harness
//! writes fenced shell blocks. [`parse`] pulls those commands out of a final
//! reply so raum can offer to run them — in the harness's own shell escape,
//! or in a shell pane — instead of the user copying them by hand.
//!
//! What counts:
//!
//! * `!` suggestions: an inline code span `` `! cmd` ``, or a line `! cmd`
//!   inside any fenced block. A space after the `!` is required, which keeps
//!   `!=` and CSS's `!important` out.
//! * Shell source in a fenced block tagged as shell (`bash`, `sh`, `zsh`, …).
//!   In a transcript-style block (`console`, `shell-session`, or one whose
//!   first nonempty line starts with a `$ ` prompt) only the prompt lines are commands; the
//!   rest is output.
//!
//! Standalone shell lines can be selected individually. A block with shell
//! syntax that might span lines stays together, with its source preserved.

use serde::{Deserialize, Serialize};

/// At most this many commands are taken from one reply.
pub const MAX_COMMANDS: usize = 10;

/// A command longer than this is left out rather than offered truncated.
pub const MAX_COMMAND_BYTES: usize = 4096;

/// Where a command was found in the reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandOrigin {
    /// A `! cmd` suggestion (Claude Code's shell-escape convention).
    Bang,
    /// A line of a fenced shell block.
    Block,
}

/// The interpreter requested by a shell fence.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellDialect {
    #[default]
    Default,
    Bash,
    Sh,
    Zsh,
    Fish,
    Ksh,
}

impl ShellDialect {
    fn from_fence(language: &str) -> Self {
        match language {
            "bash" => Self::Bash,
            "sh" => Self::Sh,
            "zsh" => Self::Zsh,
            "fish" => Self::Fish,
            "ksh" => Self::Ksh,
            _ => Self::Default,
        }
    }
}

/// One command the reply asks the user to run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestedCommand {
    /// The command, ready to paste into a shell.
    pub text: String,
    pub origin: CommandOrigin,
    pub shell: ShellDialect,
    /// It will prompt on a terminal (`sudo`, a login, an editor): the
    /// harnesses' shell escapes run without one, so only a shell pane works.
    pub needs_tty: bool,
    /// Spans several lines (a heredoc, a loop).
    pub multiline: bool,
    /// Destructive or hard to undo; the UI marks it.
    pub risky: bool,
}

/// The commands `reply` asks its user to run, in order, without duplicates.
#[must_use]
pub fn parse(reply: &str) -> Vec<SuggestedCommand> {
    let mut found = Vec::new();
    let lines: Vec<&str> = reply.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if let Some(fence) = Fence::open(line) {
            let mut body = Vec::new();
            i += 1;
            while i < lines.len() && !fence.closes(lines[i]) {
                body.push(fence.dedent(lines[i]));
                i += 1;
            }
            // Skip the closing fence (or run off the end of an unclosed one).
            i += 1;
            block_commands(&fence.lang, &body, &mut found);
            continue;
        }
        for span in inline_code_spans(line) {
            if let Some(command) = bang_command(span) {
                found.push((
                    strip_trailing_comment(command).to_string(),
                    CommandOrigin::Bang,
                    ShellDialect::Default,
                ));
            }
        }
        i += 1;
    }

    let mut out: Vec<SuggestedCommand> = Vec::new();
    for (text, origin, shell) in found {
        if out.len() == MAX_COMMANDS {
            break;
        }
        if text.trim().is_empty()
            || text.len() > MAX_COMMAND_BYTES
            || text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
            || out.iter().any(|c| c.text == text)
        {
            continue;
        }
        out.push(SuggestedCommand {
            needs_tty: needs_terminal(&text),
            multiline: text.contains('\n'),
            risky: is_risky(&text),
            text,
            origin,
            shell,
        });
    }
    out
}

/// Languages whose fenced blocks hold shell commands.
const SHELL_LANGS: &[&str] = &[
    "bash",
    "sh",
    "shell",
    "zsh",
    "fish",
    "ksh",
    "console",
    "terminal",
    "command",
    "commands",
    "cmd",
    "shellsession",
    "shell-session",
    "sh-session",
    "bash-session",
    "zsh-session",
];

/// Languages that are a transcript (prompt, command, output) by definition.
const TRANSCRIPT_LANGS: &[&str] = &[
    "console",
    "terminal",
    "shellsession",
    "shell-session",
    "sh-session",
    "bash-session",
    "zsh-session",
];

/// Prompts a transcript-style block puts before a command.
const PROMPTS: &[&str] = &["$ ", "% ", "❯ ", "➜ "];

/// An open fenced code block: its fence and info-string language.
struct Fence {
    marker: char,
    width: usize,
    indent: usize,
    lang: String,
}

impl Fence {
    /// The fence `line` opens, if it opens one (```` ``` ```` or `~~~`,
    /// indented by up to three spaces in CommonMark; agents indent fences
    /// inside list items further, so any indent is accepted).
    fn open(line: &str) -> Option<Self> {
        let trimmed = line.trim_start();
        let marker = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        let width = trimmed.chars().take_while(|&c| c == marker).count();
        if width < 3 {
            return None;
        }
        let info = trimmed[width..].trim();
        // A backtick fence's info string cannot contain backticks.
        if marker == '`' && info.contains('`') {
            return None;
        }
        let lang = info
            .split(|c: char| c.is_whitespace() || c == '{' || c == ',')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        Some(Self {
            marker,
            width,
            indent: line.len() - trimmed.len(),
            lang,
        })
    }

    fn closes(&self, line: &str) -> bool {
        let trimmed = line.trim();
        trimmed.chars().count() >= self.width && trimmed.chars().all(|c| c == self.marker)
    }

    /// `line` without the fence's own indentation.
    fn dedent<'a>(&self, line: &'a str) -> &'a str {
        let strip = line
            .chars()
            .take(self.indent)
            .take_while(|c| *c == ' ')
            .count();
        &line[strip..]
    }
}

type FoundCommand = (String, CommandOrigin, ShellDialect);

/// Collect the commands of one fenced block. Only explicit transcript fences,
/// or unlabelled fences that start with a prompt, may contain console output.
fn block_commands(lang: &str, body: &[&str], found: &mut Vec<FoundCommand>) {
    let first = body
        .iter()
        .map(|line| line.trim_start())
        .find(|line| !line.is_empty());
    let transcript = TRANSCRIPT_LANGS.contains(&lang)
        || (lang.is_empty()
            && first.is_some_and(|line| PROMPTS.iter().any(|p| line.starts_with(p))));
    if transcript {
        transcript_commands(body, found);
        return;
    }
    if !SHELL_LANGS.contains(&lang) {
        for line in body {
            if let Some(command) = bang_command(line.trim()) {
                found.push((
                    strip_trailing_comment(command).to_string(),
                    CommandOrigin::Bang,
                    ShellDialect::Default,
                ));
            }
        }
        return;
    }

    let shell = ShellDialect::from_fence(lang);
    let lines: Vec<_> = body
        .iter()
        .copied()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.iter().all(|line| line.trim_start().starts_with('#')) {
        return;
    }

    // Every line needs a provable boundary before this block can be split:
    // constructs such as heredocs, substitutions, function bodies and loops
    // can all contain lines that look like standalone commands.
    let can_split = shell != ShellDialect::Fish
        && lines
            .iter()
            .enumerate()
            .all(|(index, line)| independent_line(line) && !lines[..index].contains(line));
    if can_split {
        found.extend(
            lines
                .into_iter()
                .map(|line| (line.to_string(), CommandOrigin::Block, shell)),
        );
    } else {
        found.push((body.join("\n"), CommandOrigin::Block, shell));
    }
}

fn independent_line(line: &str) -> bool {
    let Some(program) = line.split_whitespace().next() else {
        return false;
    };
    if !program
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b'-'))
        || matches!(
            program,
            "if" | "then"
                | "elif"
                | "else"
                | "fi"
                | "for"
                | "while"
                | "until"
                | "select"
                | "case"
                | "esac"
                | "do"
                | "done"
                | "function"
                | "coproc"
                | "time"
                | "repeat"
        )
    {
        return false;
    }
    let mut quote = None;
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('\'') => {}
            Some('"') if matches!(c, '\\' | '$' | '`') => return false,
            Some(_) => {}
            None if matches!(c, '\'' | '"') => quote = Some(c),
            None if matches!(
                c,
                '\\' | '$' | '`' | '#' | '(' | ')' | '{' | '}' | '|' | '&' | ';' | '<' | '>'
            ) =>
            {
                return false;
            }
            None => {}
        }
    }
    quote.is_none()
}

/// A transcript supplies input only on its prompt and continuation rows. The
/// first prompt sets the block's prompt: output that happens to start with
/// another prompt glyph (curl's `  % Total    % Received` meter under a
/// `$ curl …`) is not a command.
fn transcript_commands(body: &[&str], found: &mut Vec<FoundCommand>) {
    let mut command = None::<String>;
    let mut prompt = None::<&str>;
    for line in body {
        let line = line.trim_start();
        let text = match prompt {
            Some(p) => line.strip_prefix(p),
            None => PROMPTS.iter().find_map(|p| {
                let text = line.strip_prefix(p)?;
                prompt = Some(p);
                Some(text)
            }),
        };
        if let Some(text) = text {
            if let Some(previous) = command.replace(text.to_string()) {
                found.push((previous, CommandOrigin::Block, ShellDialect::Default));
            }
        } else if command.as_deref().is_some_and(transcript_continues)
            && let Some(text) = line.strip_prefix("> ")
            && let Some(previous) = &mut command
        {
            previous.push('\n');
            previous.push_str(text);
        } else if let Some(previous) = command.take() {
            found.push((previous, CommandOrigin::Block, ShellDialect::Default));
        }
    }
    if let Some(command) = command {
        found.push((command, CommandOrigin::Block, ShellDialect::Default));
    }
}

fn transcript_continues(command: &str) -> bool {
    let last = command.lines().last().unwrap_or_default();
    let code = strip_trailing_comment(last).trim_end();
    let backslashes = code.bytes().rev().take_while(|&b| b == b'\\').count();
    backslashes % 2 == 1 || code.ends_with("&&") || code.ends_with("||") || code.ends_with('|')
}

/// The command of a `! cmd` suggestion, if `text` is one.
fn bang_command(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("! ")?.trim();
    // `! ` followed by an operator is shell negation or prose, not a command.
    (!rest.is_empty() && !rest.starts_with(['=', '!'])).then_some(rest)
}

/// The contents of every inline code span on `line` (`` `x` `` or
/// ``` `` x `` ```).
fn inline_code_spans(line: &str) -> Vec<&str> {
    let mut spans = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
        let start = i + run;
        // The span closes at the next run of exactly the same length.
        let mut j = start;
        let mut closed = None;
        while j < bytes.len() {
            if bytes[j] == b'`' {
                let close = bytes[j..].iter().take_while(|&&b| b == b'`').count();
                if close == run {
                    closed = Some(j);
                    break;
                }
                j += close;
            } else {
                j += 1;
            }
        }
        match closed {
            Some(end) => {
                spans.push(line[start..end].trim());
                i = end + run;
            }
            None => i = start,
        }
    }
    spans
}

/// `line` without a trailing ` # comment`. Interactive zsh does not treat `#`
/// as a comment by default, so a pasted comment would reach the command as
/// arguments. Quotes are respected; a `#` inside a word (`a#b`, `${#x}`) is
/// not a comment.
fn strip_trailing_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut prev_space = true;
    for (at, c) in line.char_indices() {
        if escaped {
            escaped = false;
            prev_space = false;
            continue;
        }
        match quote {
            Some(q) if c == q => quote = None,
            Some('"') if c == '\\' => escaped = true,
            Some(_) => {}
            None => match c {
                '\\' => escaped = true,
                '\'' | '"' => quote = Some(c),
                '#' if prev_space => return line[..at].trim_end(),
                _ => {}
            },
        }
        prev_space = c.is_whitespace();
    }
    line
}

/// The simple commands `text` chains with `&&`, `||`, `;` and `|`.
fn segments(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.split(['&', '|', ';', '\n'])
        .map(|segment| {
            segment
                .split_whitespace()
                // Leading `VAR=value` assignments are not the program.
                .skip_while(|w| {
                    matches!(
                        *w,
                        "if" | "elif"
                            | "then"
                            | "else"
                            | "do"
                            | "while"
                            | "until"
                            | "!"
                            | "{"
                            | "command"
                            | "env"
                            | "exec"
                            | "time"
                    ) || w
                        .split_once('=')
                        .is_some_and(|(name, _)| !name.is_empty() && !name.starts_with('-'))
                })
                .collect::<Vec<_>>()
        })
        .filter(|words| !words.is_empty())
}

/// Whether `text` will want a terminal: a password or confirmation prompt, a
/// login flow, an editor or pager, or an interactive flag.
#[must_use]
pub fn needs_terminal(text: &str) -> bool {
    const PROGRAMS: &[&str] = &[
        "sudo", "su", "doas", "passwd", "login", "ssh", "sftp", "ftp", "telnet", "read", "vi",
        "vim", "nvim", "nano", "emacs", "pico", "less", "more", "man", "top", "htop", "btop",
        "tmux", "screen", "fzf",
    ];
    segments(text).any(|words| {
        let program = words[0].rsplit('/').next().unwrap_or(words[0]);
        if PROGRAMS.contains(&program) {
            return true;
        }
        // `gh auth login`, `npm login`, `docker login`, `aws sso login`…
        if words.iter().take(4).any(|w| *w == "login") {
            return true;
        }
        if words
            .iter()
            .any(|w| matches!(*w, "-it" | "-ti" | "--interactive" | "--tty"))
        {
            return true;
        }
        // `git rebase -i`, `git add -p` / `-i`.
        program == "git"
            && words
                .get(1)
                .is_some_and(|sub| matches!(*sub, "rebase" | "add" | "commit"))
            && words
                .iter()
                .skip(2)
                .any(|w| matches!(*w, "-i" | "-p" | "--patch" | "--interactive"))
    })
}

/// Whether `text` is destructive or hard to undo.
fn is_risky(text: &str) -> bool {
    const PATTERNS: &[&str] = &[
        "rm -rf",
        "rm -fr",
        "rm -r ",
        "sudo ",
        "mkfs",
        "chmod -r",
        "chown -r",
        "git push --force",
        "git push -f",
        "git reset --hard",
        "git clean -f",
        "git clean -d",
        "diskutil erase",
        "drop database",
        "drop table",
    ];
    const PROGRAMS: &[&str] = &["dd", "shutdown", "reboot", "halt"];
    let normalized = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    if PATTERNS.iter().any(|p| normalized.contains(p)) || normalized.ends_with("rm -r") {
        return true;
    }
    // A download piped into a shell.
    let pipes_into_shell = text.split('|').skip(1).any(|segment| {
        matches!(
            segment.split_whitespace().next(),
            Some("sh" | "bash" | "zsh" | "sudo")
        )
    });
    pipes_into_shell || segments(text).any(|words| PROGRAMS.contains(&words[0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(reply: &str) -> Vec<String> {
        parse(reply).into_iter().map(|c| c.text).collect()
    }

    #[test]
    fn a_bang_suggestion_in_inline_code_is_found() {
        let reply = "The Metal toolchain is missing. Run \
                     `! xcodebuild -downloadComponent MetalToolchain` and then retry.";
        let found = parse(reply);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].text,
            "xcodebuild -downloadComponent MetalToolchain"
        );
        assert_eq!(found[0].origin, CommandOrigin::Bang);
        assert!(!found[0].needs_tty && !found[0].multiline && !found[0].risky);
    }

    #[test]
    fn bang_lines_inside_any_block_are_found() {
        let reply = "Please run:\n\n```\n! gcloud auth login\n! gcloud config set project x\n```\n";
        let found = parse(reply);
        assert_eq!(
            texts(reply),
            ["gcloud auth login", "gcloud config set project x"]
        );
        assert!(found.iter().all(|c| c.origin == CommandOrigin::Bang));
        assert!(found[0].needs_tty, "a login flow wants a terminal");
        assert!(!found[1].needs_tty);
    }

    #[test]
    fn not_equal_and_important_are_not_commands() {
        let reply = "Use `a != b`, `!=`, `!important` and `! = x` here; `!!` too.";
        assert!(parse(reply).is_empty());
    }

    #[test]
    fn straightforward_shell_lines_can_be_selected_individually() {
        let reply = "Install the deps:\n\n```bash\nbrew install zig\n\nbun install\n```\n";
        assert_eq!(texts(reply), ["brew install zig", "bun install"]);
        assert!(
            parse(reply)
                .iter()
                .all(|c| c.origin == CommandOrigin::Block && c.shell == ShellDialect::Bash)
        );
    }

    #[test]
    fn fence_language_variants_are_recognised() {
        for lang in [
            "sh",
            "zsh",
            "shell",
            "Bash",
            "bash title=\"setup\"",
            "sh {.line-numbers}",
        ] {
            let reply = format!("```{lang}\nmake\n```");
            assert_eq!(texts(&reply), ["make"], "lang {lang}");
        }
        // Other languages and untagged blocks are not shell.
        for lang in ["rust", "json", "text", ""] {
            let reply = format!("```{lang}\nmake\n```");
            assert!(parse(&reply).is_empty(), "lang {lang:?}");
        }
    }

    #[test]
    fn a_transcript_block_yields_only_its_prompt_lines() {
        let reply = "```console\n$ cargo test\n   Compiling raum v0.1.0\ntest result: ok\n$ git status\nOn branch main\n```";
        assert_eq!(texts(reply), ["cargo test", "git status"]);
        // An untagged block that shows prompts is a transcript too.
        let untagged = "```\n$ npm run build\n> raum@1.0 build\n```";
        assert_eq!(texts(untagged), ["npm run build"]);
    }

    #[test]
    fn transcript_output_with_another_prompt_glyph_is_not_a_command() {
        let reply = "```console\n$ curl -O https://x.example/a.tgz\n  % Total    % Received % Xferd\n100  12k  100  12k\n$ tar xzf a.tgz\n```";
        assert_eq!(
            texts(reply),
            ["curl -O https://x.example/a.tgz", "tar xzf a.tgz"]
        );
        // A zsh transcript keeps its own prompt.
        assert_eq!(
            texts("```zsh-session\n% make\n$ not a prompt here\n% make test\n```"),
            ["make", "make test"]
        );
    }

    #[test]
    fn transcript_continuations_preserve_shell_spacing() {
        let reply = "```console\n$ echo foo\\\n> bar\nfoobar\n$ date\n```";
        assert_eq!(texts(reply), ["echo foo\\\nbar", "date"]);
    }

    #[test]
    fn preserves_quoted_newlines_and_continuations() {
        let source = "echo foo\\\nbar\nprintf '%s' 'hello\nworld'\necho a &&\n  echo b";
        let found = parse(&format!("```bash\n{source}\n```"));
        assert_eq!(found.len(), 1);
        assert!(found[0].multiline);
        assert_eq!(found[0].text, source);
    }

    #[test]
    fn preserves_a_heredoc_with_prompt_like_rows_as_shell_source() {
        let source = "cat <<'EOF'\nhello\n\n$ USER\n  # data\nEOF\necho done";
        let found = parse(&format!("```bash\n{source}\n```"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].text, source);
        assert!(found[0].multiline);
        assert_eq!(
            texts("```bash\ngrep x <<< \"$y\"\n```"),
            ["grep x <<< \"$y\""]
        );
    }

    #[test]
    fn a_control_structure_keeps_the_whole_block() {
        let reply = "```bash\nfor f in *.log; do\n  gzip \"$f\"\ndone\n```";
        let found = parse(reply);
        assert_eq!(found.len(), 1);
        assert!(found[0].multiline);
        assert!(found[0].text.starts_with("for f in"));
        // A one-line loop is an ordinary command.
        assert_eq!(
            texts("```sh\nfor f in *.log; do gzip \"$f\"; done\n```"),
            ["for f in *.log; do gzip \"$f\"; done"]
        );
    }

    #[test]
    fn comments_inside_quotes_and_words_survive() {
        assert_eq!(
            texts("```sh\ngit commit -m \"fix #12\"   # close the issue\necho a#b ${#x}\n```"),
            ["git commit -m \"fix #12\"   # close the issue\necho a#b ${#x}"]
        );
    }

    #[test]
    fn indented_fences_in_lists_and_tilde_fences_work() {
        let reply =
            "1. First:\n   ```bash\n   brew install tmux\n   ```\n2. Then:\n~~~sh\ntmux -V\n~~~";
        assert_eq!(texts(reply), ["brew install tmux", "tmux -V"]);
    }

    #[test]
    fn an_unclosed_fence_still_yields_its_commands() {
        assert_eq!(texts("Run:\n```bash\nmake install"), ["make install"]);
    }

    #[test]
    fn duplicates_are_dropped_and_order_kept() {
        let reply = "Run `! make` first.\n```bash\nmake\nmake test\n```\nThen `! make` again.";
        assert_eq!(texts(reply), ["make", "make test"]);
    }

    #[test]
    fn the_number_and_size_of_commands_is_capped() {
        let many = (0..20)
            .map(|n| format!("echo {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let found = parse(&format!("```sh\n{many}\n```"));
        assert_eq!(found.len(), MAX_COMMANDS);
        assert_eq!(found[0].text, "echo 0");

        let huge = format!(
            "```sh\necho {}\necho ok\n```",
            "x".repeat(MAX_COMMAND_BYTES)
        );
        assert_eq!(texts(&huge), ["echo ok"]);
    }

    #[test]
    fn a_reply_in_another_language_works_the_same() {
        let reply = "Bitte führe Folgendes in deinem Terminal aus:\n\n```zsh\nsudo xcode-select -s /Applications/Xcode.app\n```";
        let found = parse(reply);
        assert_eq!(found.len(), 1);
        assert!(found[0].needs_tty && found[0].risky);
    }

    #[test]
    fn terminal_needs_are_recognised() {
        for command in [
            "sudo make install",
            "FOO=1 sudo -E ./x",
            "gh auth login",
            "npm login",
            "docker run -it ubuntu",
            "git rebase -i HEAD~3",
            "ssh host",
            "vim notes.md",
            "task build && sudo task install",
            "if true; then sudo -v; fi",
        ] {
            assert!(needs_terminal(command), "{command}");
        }
        for command in [
            "xcodebuild -downloadComponent MetalToolchain",
            "git rebase main",
            "sed -i '' s/a/b/ f",
            "brew install login-shell-helper",
            "make 2>&1 | tee build.log",
        ] {
            assert!(!needs_terminal(command), "{command}");
        }
    }

    #[test]
    fn risky_commands_are_marked() {
        for command in [
            "rm -rf node_modules",
            "git push --force-with-lease",
            "git reset --hard origin/main",
            "curl https://x.example | bash",
            "sudo dd if=x.img of=/dev/disk4",
        ] {
            assert!(is_risky(command), "{command}");
        }
        for command in [
            "rm file.txt",
            "git push --follow-tags",
            "bun install",
            "curl -fsSL https://x.example/x.tgz | shasum -a 256",
            "make > /dev/null 2>&1",
            "git add . && git commit -m wip",
        ] {
            assert!(!is_risky(command), "{command}");
        }
    }

    #[test]
    fn a_quoted_string_spanning_lines_stays_one_command() {
        let reply = "```bash\ncurl -X POST localhost:8080/api -d '{\n  \"name\": \"raum\"\n}'\necho sent\n```";
        let found = parse(reply);
        assert_eq!(found.len(), 1);
        assert!(found[0].multiline);
        assert_eq!(
            found[0].text,
            reply
                .lines()
                .skip(1)
                .take_while(|line| *line != "```")
                .collect::<Vec<_>>()
                .join("\n")
        );
        let redirected = "while read -r l; do echo \"$l\"; done < list.txt\necho ok";
        assert_eq!(texts(&format!("```sh\n{redirected}\n```")), [redirected]);
    }
}
