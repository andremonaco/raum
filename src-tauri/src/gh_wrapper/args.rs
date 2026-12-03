//! Which `gh` command lines open a pull request.
//!
//! The wrapper sees `gh`'s arguments as typed and must tell, without running
//! anything, whether they create a pull request: `gh pr create` (alias
//! `new`) in any spelling, a REST `POST` to `repos/{owner}/{repo}/pulls`,
//! or a GraphQL `createPullRequest` mutation. Everything else — including
//! `--help` and `--dry-run`, which create nothing — is [`GhCall::Other`] and
//! goes to the real `gh` untouched.
//!
//! The parsing mirrors how `gh` (cobra + pflag) reads a command line: flags
//! may come before or after the subcommand, a value-taking flag takes the
//! rest of its token (`-Bmain`, `--base=main`) or the next one, short
//! booleans cluster (`-dw`), and `--` ends the flags.

/// What a `gh` command line does, as far as the review gate cares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GhCall {
    /// Anything that does not open a pull request.
    Other,
    /// Opens a pull request.
    CreatePr(PrCreate),
}

/// The parts of a pull-request creation the gate needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PrCreate {
    /// The base branch, when the command names one.
    pub base: Option<String>,
    /// The head branch, when the command names one (`owner:branch` is kept
    /// as typed).
    pub head: Option<String>,
}

/// Classify `gh`'s arguments (everything after `gh`).
pub(crate) fn classify(args: &[String]) -> GhCall {
    // Top level: `gh` itself only has `--help` and `--version`; anything else
    // flag-shaped before the command is skipped the way cobra would.
    let Some((at, command)) = first_command(args) else {
        return GhCall::Other;
    };
    if is_help(&args[..at]) {
        return GhCall::Other;
    }
    let rest = &args[at + 1..];
    match command {
        "pr" => classify_pr(rest),
        "api" => classify_api(rest),
        _ => GhCall::Other,
    }
}

/// `gh pr …`: find the subcommand the way cobra does, then read `create`'s
/// flags from every other token (they may stand on either side of it).
fn classify_pr(args: &[String]) -> GhCall {
    let Some((at, sub)) = first_command(args) else {
        return GhCall::Other;
    };
    if !matches!(sub, "create" | "new") {
        return GhCall::Other;
    }
    let flags: Vec<String> = args
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != at)
        .map(|(_, a)| a.clone())
        .collect();
    let parsed = parse(&flags, CREATE_VALUE_SHORTS, CREATE_VALUE_LONGS);
    if parsed.has(&["h", "help", "dry-run"]) {
        return GhCall::Other;
    }
    GhCall::CreatePr(PrCreate {
        base: parsed.last(&["B", "base"]),
        head: parsed.last(&["H", "head"]),
    })
}

/// `gh api …`: a `POST` to a repository's `pulls` collection, or a GraphQL
/// `createPullRequest`.
fn classify_api(args: &[String]) -> GhCall {
    let parsed = parse(args, API_VALUE_SHORTS, API_VALUE_LONGS);
    if parsed.has(&["h", "help"]) {
        return GhCall::Other;
    }
    let Some(endpoint) = parsed.positionals.first() else {
        return GhCall::Other;
    };
    let fields: Vec<(String, String)> = parsed
        .values(&["f", "raw-field", "F", "field"])
        .into_iter()
        .map(|kv| match kv.split_once('=') {
            Some((k, v)) => (k.to_string(), v.to_string()),
            None => (kv, String::new()),
        })
        .collect();
    let input = parsed.last(&["input"]);
    let method = parsed.last(&["X", "method"]).map_or_else(
        // gh's own rule: fields or an input body make it a POST.
        || {
            if fields.is_empty() && input.is_none() {
                "GET".to_string()
            } else {
                "POST".to_string()
            }
        },
        |m| m.to_ascii_uppercase(),
    );
    if method != "POST" {
        return GhCall::Other;
    }
    let body = input.as_deref().and_then(read_input);
    if is_graphql(endpoint) {
        let mentions = |text: &str| text.to_ascii_lowercase().contains("createpullrequest");
        let creates =
            fields.iter().any(|(_, v)| mentions(v)) || body.as_deref().is_some_and(mentions);
        return if creates {
            GhCall::CreatePr(PrCreate::default())
        } else {
            GhCall::Other
        };
    }
    if !is_pulls_collection(endpoint) {
        return GhCall::Other;
    }
    let from_body = |key: &str| {
        let json: serde_json::Value = serde_json::from_str(body.as_deref()?).ok()?;
        json.get(key)?.as_str().map(str::to_string)
    };
    let field = |key: &str| {
        fields
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .or_else(|| from_body(key))
            .filter(|v| !v.is_empty())
    };
    GhCall::CreatePr(PrCreate {
        base: field("base"),
        head: field("head"),
    })
}

/// `gh api --input <file>`: the body, when it is a readable file (`-` is
/// stdin, which the real `gh` must still get, so it is not read here).
fn read_input(path: &str) -> Option<String> {
    if path == "-" {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn is_graphql(endpoint: &str) -> bool {
    path_segments(endpoint) == ["graphql"]
}

/// `repos/{owner}/{repo}/pulls`, with or without a leading or trailing
/// slash, a query string, or a full API URL in front (`https://host/`,
/// GHES's `api/v3/`).
fn is_pulls_collection(endpoint: &str) -> bool {
    let segments = path_segments(endpoint);
    matches!(segments.as_slice(), ["repos", _, _, "pulls"])
}

fn path_segments(endpoint: &str) -> Vec<&str> {
    let path = endpoint.split(['?', '#']).next().unwrap_or_default();
    let path = match path.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or("", |(_, p)| p),
        None => path,
    };
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["api", "v3", rest @ ..] => rest.to_vec(),
        _ => segments,
    }
}

/// `gh pr create`'s value-taking flags (`-R` is `pr`'s persistent one).
const CREATE_VALUE_SHORTS: &str = "aBbFHlmprTtR";
const CREATE_VALUE_LONGS: &[&str] = &[
    "assignee",
    "base",
    "body",
    "body-file",
    "head",
    "label",
    "milestone",
    "project",
    "recover",
    "reviewer",
    "template",
    "title",
    "repo",
];

/// `gh api`'s value-taking flags.
const API_VALUE_SHORTS: &str = "XFfHqpt";
const API_VALUE_LONGS: &[&str] = &[
    "method",
    "field",
    "raw-field",
    "header",
    "hostname",
    "input",
    "jq",
    "preview",
    "template",
    "cache",
];

/// The first positional token of a command line and its index, skipping
/// flags as cobra does when it looks for a subcommand: `--name` and a
/// two-letter `-x` without `=` take the next token along (unless they are
/// `--help` / `-h`), anything else flag-shaped stands alone.
fn first_command(args: &[String]) -> Option<(usize, &str)> {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        let s = arg.as_str();
        if s == "--" {
            return args.get(i + 1).map(|a| (i + 1, a.as_str()));
        }
        if let Some(long) = s.strip_prefix("--") {
            i += if long.contains('=') || long == "help" {
                1
            } else {
                2
            };
            continue;
        }
        if s.len() == 2 && s.starts_with('-') && s != "-h" {
            i += 2;
            continue;
        }
        if s.starts_with('-') || s.is_empty() {
            i += 1;
            continue;
        }
        return Some((i, s));
    }
    None
}

fn is_help(args: &[String]) -> bool {
    args.iter()
        .any(|a| matches!(a.as_str(), "-h" | "--help" | "--version"))
}

/// A command line split into flags and positionals.
#[derive(Debug, Default)]
struct Parsed {
    /// `(name, value)`: `name` without dashes, short flags as one letter.
    flags: Vec<(String, Option<String>)>,
    positionals: Vec<String>,
}

impl Parsed {
    fn has(&self, names: &[&str]) -> bool {
        self.flags.iter().any(|(n, _)| names.contains(&n.as_str()))
    }

    /// Every value given to any of `names`, in order.
    fn values(&self, names: &[&str]) -> Vec<String> {
        self.flags
            .iter()
            .filter(|(n, _)| names.contains(&n.as_str()))
            .filter_map(|(_, v)| v.clone())
            .collect()
    }

    /// The value the last of `names` was given — pflag keeps the last.
    fn last(&self, names: &[&str]) -> Option<String> {
        self.values(names).pop()
    }
}

/// Split `args` the way pflag does, knowing which flags take a value.
fn parse(args: &[String], value_shorts: &str, value_longs: &[&str]) -> Parsed {
    let mut parsed = Parsed::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg == "--" {
            parsed.positionals.extend(it.by_ref().cloned());
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            match long.split_once('=') {
                Some((name, value)) => {
                    parsed
                        .flags
                        .push((name.to_string(), Some(value.to_string())));
                }
                None if value_longs.contains(&long) => {
                    parsed.flags.push((long.to_string(), it.next().cloned()));
                }
                None => parsed.flags.push((long.to_string(), None)),
            }
            continue;
        }
        let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty()) else {
            parsed.positionals.push(arg.clone());
            continue;
        };
        // A cluster of shorts: booleans until the first value-taking one,
        // which takes the rest of the token (`-Bmain`, `-B=main`) or the next.
        for (at, c) in cluster.char_indices() {
            if value_shorts.contains(c) {
                let rest = &cluster[at + c.len_utf8()..];
                let value = if rest.is_empty() {
                    it.next().cloned()
                } else {
                    Some(rest.strip_prefix('=').unwrap_or(rest).to_string())
                };
                parsed.flags.push((c.to_string(), value));
                break;
            }
            parsed.flags.push((c.to_string(), None));
        }
    }
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(line: &str) -> GhCall {
        let args: Vec<String> = shell_words(line);
        classify(&args)
    }

    /// Whitespace split with single quotes grouping — enough for these tests.
    fn shell_words(line: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut quoted = false;
        let mut any = false;
        for c in line.chars() {
            match c {
                '\'' => {
                    quoted = !quoted;
                    any = true;
                }
                ' ' if !quoted => {
                    if any {
                        out.push(std::mem::take(&mut cur));
                        any = false;
                    }
                }
                c => {
                    cur.push(c);
                    any = true;
                }
            }
        }
        if any {
            out.push(cur);
        }
        out
    }

    fn create(base: Option<&str>, head: Option<&str>) -> GhCall {
        GhCall::CreatePr(PrCreate {
            base: base.map(str::to_string),
            head: head.map(str::to_string),
        })
    }

    #[test]
    fn gh_pr_create_is_caught_however_it_is_spelled() {
        for line in [
            "pr create",
            "pr new",
            "pr create --fill",
            "pr create --web",
            "pr create -w",
            "pr create --draft --title 'create a thing' --body ''",
            "pr -R o/r create",
            "pr --repo o/r create",
            "pr --repo=o/r create",
            "pr create -R o/r --fill-first",
            "pr create -dt title",
            "pr -t title create",
        ] {
            assert_eq!(call(line), create(None, None), "{line}");
        }
    }

    #[test]
    fn the_base_and_head_are_read_from_any_spelling() {
        assert_eq!(call("pr create -B dev"), create(Some("dev"), None));
        assert_eq!(call("pr create --base dev"), create(Some("dev"), None));
        assert_eq!(call("pr create --base=dev"), create(Some("dev"), None));
        assert_eq!(call("pr create -Bdev"), create(Some("dev"), None));
        assert_eq!(call("pr create -dB dev"), create(Some("dev"), None));
        assert_eq!(call("pr -R o/r create -B dev"), create(Some("dev"), None));
        assert_eq!(call("pr -B dev create"), create(Some("dev"), None));
        assert_eq!(
            call("pr create -H me:feat/x --base main"),
            create(Some("main"), Some("me:feat/x"))
        );
        assert_eq!(call("pr create -B a -B b"), create(Some("b"), None));
        // A title that looks like a flag is a value, not a flag.
        assert_eq!(call("pr create -t -B"), create(None, None));
    }

    #[test]
    fn what_creates_no_pull_request_passes_through() {
        for line in [
            "",
            "--version",
            "help pr create",
            "pr",
            "pr view",
            "pr view create",
            "pr list -R o/r",
            "pr checkout create",
            "pr merge 1",
            "pr create --help",
            "pr create -h",
            "pr create --dry-run",
            "pr --help create",
            "issue create",
            "repo create x",
            "release create v1",
            "search prs create",
            "co 1",
        ] {
            assert_eq!(call(line), GhCall::Other, "{line}");
        }
    }

    #[test]
    fn an_api_post_to_the_pulls_collection_is_pull_request_creation() {
        for line in [
            "api -X POST repos/o/r/pulls",
            "api -XPOST repos/o/r/pulls",
            "api --method POST repos/o/r/pulls",
            "api --method=post /repos/o/r/pulls/",
            "api repos/{owner}/{repo}/pulls -f title=x",
            "api repos/o/r/pulls -F draft=true",
            "api repos/o/r/pulls?x=1 -X POST",
            "api -H 'Accept: application/json' -X POST repos/o/r/pulls",
            "api https://api.github.com/repos/o/r/pulls -X POST",
            "api https://ghe.example/api/v3/repos/o/r/pulls -X POST",
            "api -X POST -- repos/o/r/pulls",
        ] {
            assert!(matches!(call(line), GhCall::CreatePr(_)), "{line}");
        }
        assert_eq!(
            call("api repos/o/r/pulls -f title=t -f head=feat -f base=dev"),
            create(Some("dev"), Some("feat"))
        );
    }

    #[test]
    fn api_reads_and_other_endpoints_pass_through() {
        for line in [
            "api repos/o/r/pulls",
            "api -X GET repos/o/r/pulls",
            "api -X GET repos/o/r/pulls -f state=open",
            "api repos/o/r/pulls/1",
            "api -X PATCH repos/o/r/pulls/1 -f state=closed",
            "api -X POST repos/o/r/pulls/1/comments -f body=x",
            "api -X POST repos/o/r/issues -f title=repos/o/r/pulls",
            "api -X POST repos/o/r/statuses/abc -f state=success",
            "api -X POST repos/o/r/pulls --help",
            "api graphql -f query='{ viewer { login } }'",
            "api user",
        ] {
            assert_eq!(call(line), GhCall::Other, "{line}");
        }
    }

    #[test]
    fn a_graphql_create_pull_request_mutation_is_caught() {
        assert_eq!(
            call(
                "api graphql -f query='mutation { createPullRequest(input: {}) { clientMutationId } }'"
            ),
            create(None, None)
        );
        assert_eq!(
            call("api graphql -F query=x -f q='mutation{CREATEPULLREQUEST}'"),
            create(None, None)
        );
    }

    #[test]
    fn an_api_body_from_a_file_is_read_for_its_base_and_head() {
        let dir = tempfile::tempdir().unwrap();
        let body = dir.path().join("body.json");
        std::fs::write(&body, r#"{"title":"t","head":"feat","base":"dev"}"#).unwrap();
        let line = format!("api repos/o/r/pulls --input {}", body.display());
        assert_eq!(call(&line), create(Some("dev"), Some("feat")));
        let mutation = dir.path().join("q.json");
        std::fs::write(&mutation, r#"{"query":"mutation { createPullRequest }"}"#).unwrap();
        let line = format!("api graphql --input {}", mutation.display());
        assert_eq!(call(&line), create(None, None));
        // stdin is the real gh's to read.
        assert_eq!(call("api graphql --input -"), GhCall::Other);
    }
}
