//! Secret redaction for text doppel keeps or hands to a model.
//!
//! doppel journals the prompts people type and the messages agents close
//! with, writes down facts about how a project is run, reads commands out of
//! session transcripts and excerpts of project files — and any of them may
//! carry a credential someone pasted. All of it ends up in `doppel.db` and in
//! prompts for a model, so it goes through [`redact_text`] at the boundary,
//! and files that hold credentials by convention are recognised by
//! [`is_secret_path`] and not read at all.
//!
//! Redaction errs toward the secret: a value that only looks like one is
//! replaced as well. It never drops the words around it, so a prompt or a
//! command still reads as what it was — `DB_PASSWORD=[redacted] psql …`.

use std::borrow::Cow;
use std::path::Path;
use std::sync::LazyLock;

use regex::{Captures, Regex};

/// What a secret is replaced with.
pub const REDACTED: &str = "[redacted]";

/// Words that make the name of a variable, key, header or flag a credential.
/// Spliced into the patterns below in place of `<CRED>`.
/// `pass` and `pwd` only as a whole part of the name (`DB_PASS`, `SMTP_PWD`,
/// `--pass`), so `bypass` and `passenger` stay names.
const CREDENTIAL: &str = r"(?:secret|token|passw(?:or)?d|passphrase|authorization|api[_-]?key|private[ _-]?key|credential|connection[ _-]?string|access[_-]?key|(?:\b|_)(?:pass|pwd)(?:\b|_))";

fn pattern(source: &str) -> Regex {
    Regex::new(&source.replace("<CRED>", CREDENTIAL)).expect("secret pattern compiles")
}

/// `-----BEGIN … PRIVATE KEY-----` through its END line. A key cut off
/// before its END is redacted to the end of the text.
static PEM: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?s)-----BEGIN[A-Z0-9 ]* PRIVATE KEY(?: BLOCK)?-----.*?(?:-----END[A-Z0-9 ]* PRIVATE KEY(?: BLOCK)?-----|\z)",
    )
});

/// `scheme://user:password@host`: the whole userinfo goes (a username can be
/// a token too), scheme and host stay. `git@host` without a password is not
/// userinfo worth hiding.
static URL_USERINFO: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"(?i)\b(?P<scheme>[a-z][a-z0-9+.\-]*://)[^\s/@:"'`]*:[^\s/"'`]*@"#));

/// Token formats with a recognisable prefix: OpenAI / Anthropic `sk-…`,
/// Stripe, GitHub, GitLab, AWS access key ids, Slack, Google API keys, npm,
/// and JWTs. They are secrets wherever they appear, named or not.
static TOKEN_SHAPES: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"\b(?:",
        r"sk-[A-Za-z0-9_\-]{16,}",
        r"|[sr]k_(?:live|test)_[A-Za-z0-9]{10,}",
        r"|gh[pousr]_[A-Za-z0-9]{20,}",
        r"|github_pat_[A-Za-z0-9_]{20,}",
        r"|glpat-[A-Za-z0-9_\-]{20,}",
        r"|(?:AKIA|ASIA)[0-9A-Z]{16}",
        r"|xox[abprs]-[A-Za-z0-9\-]{10,}",
        r"|AIza[0-9A-Za-z_\-]{35}",
        r"|npm_[A-Za-z0-9]{36}",
        r"|eyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]*",
        r")",
    ))
});

/// `--token value` / `--api-key "value"`: the flag form where a space
/// separates name and value (`--name=value` is an assignment). A value never
/// starts with `-`, so `--no-token --password x` still finds `x`.
static FLAG: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?i)(?P<head>(?:^|[\s"'(])--?(?P<name>[a-z0-9_\-]*<CRED>[a-z0-9_\-]*)[ \t]+)(?P<value>"[^"\n]*"|'[^'\n]*'|[^\s"'`\-][^\s"'`]*)"#,
    )
});

/// `NAME=value`, `NAME: value`, `"name": "value"`, `name := value`, and
/// `Authorization: Bearer value`. The value must sit on the same line, and
/// an unquoted one cannot start with `=`, `>` or `:`, so `token == x`,
/// `token => x` and `Token::new` are not assignments.
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?i)(?P<head>\b(?P<name>[a-z0-9_.\-]*<CRED>[a-z0-9_.\-]*)["']?[ \t]*(?::=|[:=])[ \t]*(?P<scheme>(?:bearer|basic|token|digest)[ \t]+)?)(?P<value>"[^"\n]*"|'[^'\n]*'|`[^`\n]*`|[^\s"'`=>:][^\s"'`]*)"#,
    )
});

/// A `Bearer` / `Basic` credential outside a named header (`"Bearer abc"`
/// in code). Six characters at least, so "Basic auth" stays prose.
static SCHEME: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)(?P<head>\b(?:bearer|basic)[ \t]+)(?P<value>[A-Za-z0-9._~+/=\-]{6,})")
});

/// `curl -u user:password` / `--user=user:password`.
static USER_PASSWORD: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r#"(?P<head>(?:^|[\s"'])(?:-u|--user)(?:[ \t]+|=)["']?[^\s:"']+:)(?P<value>[^\s"']+)"#)
});

/// A password glued to `-p` (`mysql -u root -phunter2`; a bare `-p` asks for
/// it) or after `sshpass -p`.
static DASH_P_PASSWORD: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?P<head>(?:\b(?:mysql|mysqldump|mysqladmin|mariadb|mariadb-dump)\b[^\n;&|]*?[ \t]-p|\bsshpass[ \t]+-p[ \t]*))(?P<value>[^\s"'][^\s]*)"#,
    )
});

/// `name: DB_PASSWORD` — Kubernetes env lists, JSON and YAML put the value
/// on the next line, under a key that names nothing.
static NAME_LINE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"(?i)\bname["']?[ \t]*[:=][ \t]*["']?[a-z0-9_.\-]*<CRED>"#));

/// The `value: …` line after a [`NAME_LINE`].
static VALUE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?i)^(?P<head>[ \t]*(?:-[ \t]*)?["']?value["']?[ \t]*[:=][ \t]*)(?P<value>\S.*?)(?P<tail>,?[ \t]*\r?)$"#,
    )
});

/// A dotted or `::` path to a field or constant: `settings.SECRET_KEY`,
/// `self.token`, `ghcr.io`. Code that names where a secret is, not the
/// secret.
static DOTTED: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[A-Za-z_][A-Za-z0-9_\-]*(?:(?:\.|::)[A-Za-z_][A-Za-z0-9_\-]*)+$"));

static WORD: LazyLock<Regex> = LazyLock::new(|| pattern(r"\S+"));

/// Replace every credential in `text` with [`REDACTED`], keeping the text
/// around it: values of credential-named variables, keys, headers and flags,
/// URL userinfo, `curl -u` passwords, tokens of a known shape, private key
/// blocks, and any long opaque word (a key, a digest, a connection string).
/// Variable references (`$TOKEN`, `${{ secrets.X }}`) and code that only
/// names a secret (`token: String`, `settings.SECRET_KEY`) are left alone.
/// Redacting twice changes nothing.
pub fn redact_text(text: &str) -> String {
    let text = PEM.replace_all(text, REDACTED);
    let text =
        URL_USERINFO.replace_all(&text, |c: &Captures| format!("{}{REDACTED}@", &c["scheme"]));
    let text = TOKEN_SHAPES.replace_all(&text, REDACTED);
    let text = FLAG.replace_all(&text, |c: &Captures| {
        format!(
            "{}{}",
            &c["head"],
            redact_value(&c["value"], &c["name"], false)
        )
    });
    let text = ASSIGNMENT.replace_all(&text, |c: &Captures| {
        // A header with an auth scheme carries a credential, never code.
        let strict = c.name("scheme").is_some();
        format!(
            "{}{}",
            &c["head"],
            redact_value(&c["value"], &c["name"], strict)
        )
    });
    let text = SCHEME.replace_all(&text, |c: &Captures| {
        let value = &c["value"];
        if is_word(value) {
            c[0].to_string()
        } else {
            format!("{}{REDACTED}", &c["head"])
        }
    });
    let text = USER_PASSWORD.replace_all(&text, |c: &Captures| {
        let value = &c["value"];
        // `docker run -u 1000:1000` is a uid and gid.
        if is_placeholder(value) || value.chars().all(|c| c.is_ascii_digit()) {
            c[0].to_string()
        } else {
            format!("{}{REDACTED}", &c["head"])
        }
    });
    let text = DASH_P_PASSWORD.replace_all(&text, |c: &Captures| {
        if is_placeholder(&c["value"]) {
            c[0].to_string()
        } else {
            format!("{}{REDACTED}", &c["head"])
        }
    });
    let text = redact_listed_values(&text);
    redact_opaque(&text).into_owned()
}

/// The redacted form of a value found after a credential name. `strict`
/// skips the "this is code" exemptions.
fn redact_value(value: &str, name: &str, strict: bool) -> String {
    if let Some(quote) = value
        .chars()
        .next()
        .filter(|c| matches!(c, '"' | '\'' | '`'))
    {
        let inner = &value[1..];
        let inner = inner.strip_suffix(quote).unwrap_or(inner);
        return if is_placeholder(inner) {
            value.to_string()
        } else {
            format!("{quote}{REDACTED}{quote}")
        };
    }
    // Punctuation that closes a sentence or a call is kept.
    let core = value.trim_end_matches([',', ';', '.', ')', ']', '}']);
    let rest = &value[core.len()..];
    if is_placeholder(core) || (!strict && is_code(core, name)) {
        value.to_string()
    } else {
        format!("{REDACTED}{rest}")
    }
}

/// Not a credential but a stand-in for one: empty, a variable or template
/// reference, a `<placeholder>`, a mask, or an earlier redaction.
fn is_placeholder(value: &str) -> bool {
    let v = value.trim();
    v.starts_with(['$', '%', '<', '{', '['])
        || v.chars()
            .all(|c| matches!(c, '*' | 'x' | 'X' | '.' | '•' | '-' | '_'))
        || matches!(
            v.to_ascii_lowercase().as_str(),
            "null" | "none" | "nil" | "undefined" | "true" | "false"
        )
}

/// An unquoted value that is an expression, a type or a passthrough rather
/// than a literal: `getpass()`, `tokens[0]`, `Option<String>`, `&str`,
/// `String`, `4096`, `config.api_key`, `token=token`.
fn is_code(value: &str, name: &str) -> bool {
    const WORDS: &[&str] = &[
        "str", "string", "int", "bool", "bytes", "await", "new", "self", "this", "required",
        "optional",
    ];
    let lower = value.to_ascii_lowercase();
    value.starts_with('&')
        || value.contains(['(', '[', '<', '{'])
        || WORDS.contains(&lower.as_str())
        || (value.len() < 8 && value.chars().all(|c| c.is_ascii_digit()))
        || DOTTED.is_match(value)
        || name
            .rsplit(['.', '-'])
            .next()
            .is_some_and(|last| last.eq_ignore_ascii_case(value))
        || name.eq_ignore_ascii_case(value)
}

/// A plain word ("authentication", "Tokens") rather than a credential.
fn is_word(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_lowercase())
}

/// The `value:` line right after a line whose `name:` is a credential.
fn redact_listed_values(text: &str) -> Cow<'_, str> {
    if !NAME_LINE.is_match(text) {
        return Cow::Borrowed(text);
    }
    let mut named = false;
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| {
            let out = if named {
                VALUE_LINE
                    .replace(line, |c: &Captures| {
                        format!(
                            "{}{}{}",
                            &c["head"],
                            redact_value(&c["value"], "value", true),
                            &c["tail"]
                        )
                    })
                    .into_owned()
            } else {
                line.to_string()
            };
            named = NAME_LINE.is_match(line);
            out
        })
        .collect();
    Cow::Owned(lines.join("\n"))
}

/// A long word of key-like characters with digits and letters: an API key,
/// a JWT, a digest, a base64 blob. The rule probe output has always used.
pub(crate) fn is_opaque(word: &str) -> bool {
    word.len() >= 32
        && word.chars().any(|c| c.is_ascii_digit())
        && word.chars().any(|c| c.is_ascii_alphabetic())
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+/=_-.:@%".contains(c))
}

/// Long opaque words, whatever their line says. URLs and file paths are
/// judged segment by segment, so `src/…/service.rs:2846` and a pull request
/// link survive while a token in a URL path does not.
fn redact_opaque(text: &str) -> Cow<'_, str> {
    WORD.replace_all(text, |c: &Captures| {
        let word = &c[0];
        let edge = |c: char| "\"'`,;:.!?()[]{}<>*".contains(c);
        let start = word.trim_start_matches(edge);
        let core = start.trim_end_matches(edge);
        if core.len() < 32 {
            return word.to_string();
        }
        let lead = &word[..word.len() - start.len()];
        let tail = &start[core.len()..];
        let redacted = if core.contains("://") {
            redact_segments(core, &['/', '?', '&', '#', '='])
        } else if is_path(core) {
            redact_segments(core, &['/'])
        } else if is_opaque(core) {
            REDACTED.to_string()
        } else {
            return word.to_string();
        };
        format!("{lead}{redacted}{tail}")
    })
}

/// `src/a/b.rs:12`, `/opt/x`, `~/.kube/prod`. Base64 never has a `.`, so a
/// file extension cannot be faked by a key; one that merely starts with `/`
/// but carries `+` or `=` is still a key.
fn is_path(word: &str) -> bool {
    word.contains('/')
        && !word.contains(['+', '='])
        && (word.starts_with(['/', '~', '.']) || has_extension(word))
}

fn has_extension(word: &str) -> bool {
    let last = word.rsplit('/').next().unwrap_or(word);
    let last = last.trim_end_matches(|c: char| c.is_ascii_digit() || c == ':');
    last.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && (1..=8).contains(&ext.len())
            && ext.starts_with(|c: char| c.is_ascii_alphabetic())
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

fn redact_segments(word: &str, delimiters: &[char]) -> String {
    let mut out = String::with_capacity(word.len());
    let mut segment = String::new();
    let flush = |segment: &mut String, out: &mut String| {
        out.push_str(if is_opaque(segment) {
            REDACTED
        } else {
            segment
        });
        segment.clear();
    };
    for c in word.chars() {
        if delimiters.contains(&c) {
            flush(&mut segment, &mut out);
            out.push(c);
        } else {
            segment.push(c);
        }
    }
    flush(&mut segment, &mut out);
    out
}

/// Files that hold credentials by convention: dotenv files (not their
/// `.example` / `.sample` / `.template`), keys and certificates bundles,
/// package-registry and git credential stores, Docker's and `gh`'s login
/// files, Terraform variables and state, kubeconfigs, `credentials*` and
/// `secrets.*` data files, and anything under `.ssh/`, `.aws/`, `.kube/` or
/// `.gnupg/`. doppel never reads them into a prompt.
///
/// `credentials*`, `secrets.*` and `kubeconfig*` name source files too
/// (`secrets.rs`, `credentials.ts`); those are code, not credentials.
///
/// The same files as globs, for a harness to deny its own read tools, are
/// [`SECRET_PATH_GLOBS`].
pub fn is_secret_path(path: &Path) -> bool {
    const DIRS: &[&str] = &[
        ".ssh",
        ".aws",
        ".kube",
        ".gnupg",
        ".azure",
        // gcloud's per-account credentials.
        "legacy_credentials",
    ];
    /// A file name that is a credential store only in its own directory.
    const IN_DIR: &[(&str, &str)] = &[(".docker", "config.json"), ("gh", "hosts.yml")];
    const NAMES: &[&str] = &[
        ".env",
        // direnv and Wrangler's local secrets.
        ".envrc",
        ".dev.vars",
        ".npmrc",
        ".netrc",
        ".pypirc",
        ".git-credentials",
        ".pgpass",
        ".htpasswd",
        ".vault-token",
        ".s3cfg",
        ".boto",
        ".dockercfg",
        ".terraformrc",
        "terraform.rc",
    ];
    const EXTENSIONS: &[&str] = &[
        "pem", "key", "p12", "pfx", "p8", "jks", "keystore", "kdbx", "ppk", "tfvars", "env",
    ];
    const KEY_FILES: &[&str] = &["id_rsa", "id_ed25519", "id_ecdsa", "id_dsa"];
    const DATA_FILES: &[&str] = &[
        "credentials",
        "secrets.",
        "kubeconfig",
        // gcloud's application default credentials and token cache.
        "application_default_credentials",
        "access_tokens",
    ];
    const SOURCE: &[&str] = &[
        "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "rb", "java", "kt", "swift", "c",
        "h", "cc", "cpp", "cs", "php", "md", "mdx",
    ];
    if path.components().any(|c| {
        let c = c.as_os_str().to_string_lossy().to_ascii_lowercase();
        DIRS.contains(&c.as_str())
    }) {
        return true;
    }
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = name.to_string_lossy().to_ascii_lowercase();
    let extension = name.rsplit_once('.').map_or("", |(_, ext)| ext);
    let parent = path
        .parent()
        .and_then(Path::file_name)
        .map(|p| p.to_string_lossy().to_ascii_lowercase());
    if IN_DIR
        .iter()
        .any(|(dir, file)| name == *file && parent.as_deref() == Some(*dir))
    {
        return true;
    }
    if NAMES.contains(&name.as_str())
        || name.contains(".tfstate")
        // `terraform.tfvars.json`, `prod.auto.tfvars.json`.
        || name.contains(".tfvars")
        || KEY_FILES.iter().any(|k| name.starts_with(k))
    {
        return true;
    }
    if let Some(rest) = name.strip_prefix(".env.") {
        return !rest
            .split('.')
            .any(|s| matches!(s, "example" | "sample" | "template"));
    }
    if !name.starts_with('.') && EXTENSIONS.contains(&extension) {
        // `prod.env` is a dotenv file; `example.env` its template.
        return extension != "env"
            || !name
                .split('.')
                .any(|s| matches!(s, "example" | "sample" | "template"));
    }
    DATA_FILES.iter().any(|d| name.starts_with(d)) && !SOURCE.contains(&extension)
}

/// The files [`is_secret_path`] names, as gitignore-style globs: `**/…`
/// anywhere under the directory a run works in, `~/…` in the user's home.
/// For a harness that lets raum deny its own read, search and list tools a
/// path (see `Capabilities::denies_secret_paths` in [`super::harness`]),
/// which then translates them into its own rule syntax.
///
/// Globs cannot express `is_secret_path`'s exceptions, so they lean toward
/// the secret: `**/.env.*` also hides `.env.example`. The data-file names
/// (`credentials`, `secrets.*`, `kubeconfig`) are spelled out with data
/// extensions instead, so `credentials.ts` stays readable. Tests keep the
/// two lists in step both ways.
pub const SECRET_PATH_GLOBS: &[&str] = &[
    // Anywhere in the project.
    "**/.env",
    "**/.env.*",
    "**/*.env",
    "**/.envrc",
    "**/.dev.vars",
    "**/*.pem",
    "**/*.key",
    "**/*.p12",
    "**/*.pfx",
    "**/*.p8",
    "**/*.jks",
    "**/*.keystore",
    "**/*.kdbx",
    "**/*.ppk",
    "**/*.tfvars",
    "**/*.tfvars.json",
    "**/*.tfstate",
    "**/*.tfstate.*",
    "**/id_rsa*",
    "**/id_ed25519*",
    "**/id_ecdsa*",
    "**/id_dsa*",
    "**/.npmrc",
    "**/.netrc",
    "**/.pypirc",
    "**/.git-credentials",
    "**/.pgpass",
    "**/.htpasswd",
    "**/.vault-token",
    "**/.s3cfg",
    "**/.boto",
    "**/.dockercfg",
    "**/.terraformrc",
    "**/terraform.rc",
    "**/application_default_credentials.json",
    "**/access_tokens.db",
    "**/credentials",
    "**/credentials.json",
    "**/credentials.yml",
    "**/credentials.yaml",
    "**/credentials.toml",
    "**/secrets.json",
    "**/secrets.yml",
    "**/secrets.yaml",
    "**/secrets.toml",
    "**/secrets.env",
    "**/kubeconfig",
    "**/kubeconfig.yml",
    "**/kubeconfig.yaml",
    "**/.ssh/**",
    "**/.aws/**",
    "**/.kube/**",
    "**/.gnupg/**",
    "**/.azure/**",
    "**/legacy_credentials/**",
    "**/.docker/config.json",
    // The user's home, outside the project.
    "~/.ssh/**",
    "~/.aws/**",
    "~/.kube/**",
    "~/.gnupg/**",
    "~/.azure/**",
    "~/.netrc",
    "~/.npmrc",
    "~/.pypirc",
    "~/.git-credentials",
    "~/.pgpass",
    "~/.vault-token",
    "~/.s3cfg",
    "~/.boto",
    "~/.terraformrc",
    "~/.terraform.d/credentials.tfrc.json",
    "~/.docker/config.json",
    "~/.config/gh/hosts.yml",
    "~/.config/gcloud/application_default_credentials.json",
    "~/.config/gcloud/credentials.db",
    "~/.config/gcloud/access_tokens.db",
    "~/.config/gcloud/legacy_credentials/**",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_text_replaces_only_the_secret() {
        let cases: &[(&str, &str)] = &[
            (
                "export GITHUB_TOKEN=abc123def",
                "export GITHUB_TOKEN=[redacted]",
            ),
            ("DB_PASSWORD: hunter2", "DB_PASSWORD: [redacted]"),
            (
                r#"{"password": "hunter2", "user": "app"}"#,
                r#"{"password": "[redacted]", "user": "app"}"#,
            ),
            (r#"password="two words""#, r#"password="[redacted]""#),
            (
                "psql --password s3cret -h db",
                "psql --password [redacted] -h db",
            ),
            ("tool --api-key=abc123 run", "tool --api-key=[redacted] run"),
            (
                "the client_secret: abc123, then retry.",
                "the client_secret: [redacted], then retry.",
            ),
            (
                r#"curl -H "Authorization: Bearer abc.def" https://api"#,
                r#"curl -H "Authorization: Bearer [redacted]" https://api"#,
            ),
            (
                "Authorization: Basic dXNlcjpwYXNz",
                "Authorization: Basic [redacted]",
            ),
            (
                r#"fetch(url, { headers: { "X-Api-Key": "k3y" } })"#,
                r#"fetch(url, { headers: { "X-Api-Key": "[redacted]" } })"#,
            ),
            ("Bearer abcdef123456", "Bearer [redacted]"),
            (
                "git clone https://oauth2:glpat-secret@gitlab.com/group/repo.git",
                "git clone https://[redacted]@gitlab.com/group/repo.git",
            ),
            (
                "postgres://app:pw@db.internal:5432/main",
                "postgres://[redacted]@db.internal:5432/main",
            ),
            (
                "curl -u admin:hunter2 https://x",
                "curl -u admin:[redacted] https://x",
            ),
            (
                "key sk-ant-api03-abcdefghijklmnop1234 here",
                "key [redacted] here",
            ),
            ("ghp_0123456789abcdefghijABCDEFGHIJ012345", "[redacted]"),
            (
                "github_pat_11ABCDEFG0123456789_abcdefghijklmnop",
                "[redacted]",
            ),
            ("aws AKIAIOSFODNN7EXAMPLE id", "aws [redacted] id"),
            (
                "posted by xoxb-1234567890-abcdefghij",
                "posted by [redacted]",
            ),
            (
                "jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U ok",
                "jwt [redacted] ok",
            ),
            (
                "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nabc\n-----END RSA PRIVATE KEY-----\nafter",
                "before\n[redacted]\nafter",
            ),
            (
                "cut\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1r",
                "cut\n[redacted]",
            ),
            (
                "- name: DB_PASSWORD\n  value: hunter2\n- name: PORT\n  value: 8080",
                "- name: DB_PASSWORD\n  value: [redacted]\n- name: PORT\n  value: 8080",
            ),
            (
                "value kJ8sd9f7a6sd5f4a3s2d1f0q9w8e7r6t5y4u3i2o1p== ok",
                "value [redacted] ok",
            ),
            ("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY", "[redacted]"),
            (
                "https://hooks.example/abc/kJ8sd9f7a6sd5f4a3s2d1f0q9w8e7r6t5y4u",
                "https://hooks.example/abc/[redacted]",
            ),
            ("DB_PASS=hunter2 ./run", "DB_PASS=[redacted] ./run"),
            ("smtp_pwd: hunter2", "smtp_pwd: [redacted]"),
            ("tool --pass hunter2 go", "tool --pass [redacted] go"),
            (
                "mysql -h db -u root -phunter2 app",
                "mysql -h db -u root -p[redacted] app",
            ),
            (
                "sshpass -p hunter2 ssh deploy@host",
                "sshpass -p [redacted] ssh deploy@host",
            ),
        ];
        for (raw, want) in cases {
            let got = redact_text(raw);
            assert_eq!(&got, want, "redacting {raw:?}");
            assert_eq!(redact_text(&got), got, "redacting {raw:?} twice");
        }
    }

    #[test]
    fn redact_text_leaves_prose_paths_and_code_alone() {
        let untouched = [
            "The token expires after an hour; refresh it before the secret rotates.",
            "Rotate the API key, then update the password in the vault.",
            "Set GITHUB_TOKEN in the environment and run `task test:rust`.",
            "See crates/raum-core/src/doppel/knowledge.rs:744.",
            "Opened https://github.com/owner/repo/pull/1234 for review.",
            "KUBECONFIG=~/.kube/prod kubectl get pods -n prod",
            "max_tokens: 4096",
            r#"let token = std::env::var("GITHUB_TOKEN")?;"#,
            "pub token: String,",
            "api_key: Option<String>,",
            "fn new(token: &str) -> Self { Token::from(token) }",
            "client = Client(api_key=api_key)",
            "secret_key = settings.SECRET_KEY",
            "GH_TOKEN=$(gh auth token) gh pr list",
            "password: ${{ secrets.DB_PASSWORD }}",
            "token: <your token here>",
            "echo $P | docker login --password-stdin ghcr.io",
            "docker run -u 1000:1000 image",
            "git push -u origin main",
            "ssh://git@github.com/owner/repo",
            "if token == expected { return }",
            "Basic authentication is disabled; bearer tokens only.",
            "claimed by doppel:ab12cd",
            "a [redacted] value",
            "bypass=fast",
            "passenger_count: many",
            "mysql -u root -p app",
            "mysql -u root -p$MYSQL_PWD app",
        ];
        for text in untouched {
            assert_eq!(redact_text(text), text);
        }
    }

    #[test]
    fn secret_paths_are_recognised() {
        let cases: &[(&str, bool)] = &[
            (".env", true),
            ("app/.env", true),
            (".env.local", true),
            (".env.production", true),
            ("certs/server.pem", true),
            ("CERTS/SERVER.PEM", true),
            ("tls/server.key", true),
            ("client.p12", true),
            ("cert.pfx", true),
            ("id_rsa", true),
            ("id_rsa.pub", true),
            ("keys/id_ed25519", true),
            (".npmrc", true),
            (".netrc", true),
            (".pypirc", true),
            (".git-credentials", true),
            ("infra/prod.tfvars", true),
            ("infra/prod.auto.tfvars.json", true),
            ("terraform.tfstate", true),
            ("terraform.tfstate.backup", true),
            ("kubeconfig", true),
            ("credentials", true),
            ("gcp/credentials.json", true),
            ("config/secrets.yml", true),
            ("/home/u/.ssh/config", true),
            (".aws/config", true),
            ("/Users/x/.kube/config", true),
            (".gnupg/pubring.kbx", true),
            ("/Users/x/.docker/config.json", true),
            ("/Users/x/.config/gh/hosts.yml", true),
            (".envrc", true),
            ("worker/.dev.vars", true),
            ("deploy/prod.env", true),
            (".pgpass", true),
            ("keys/id_ecdsa", true),
            ("AuthKey_ABC123.p8", true),
            ("android/release.keystore", true),
            ("/Users/x/.azure/msal_token_cache.json", true),
            (
                "/Users/x/.config/gcloud/application_default_credentials.json",
                true,
            ),
            (
                "/Users/x/.config/gcloud/legacy_credentials/a@b/adc.json",
                true,
            ),
            ("/Users/x/.terraform.d/credentials.tfrc.json", true),
            ("deploy/example.env", false),
            ("src/env.rs", false),
            ("config.json", false),
            ("hosts.yml", false),
            ("deploy/hosts.yml", false),
            (".env.example", false),
            (".env.sample", false),
            (".env.template", false),
            (".env.local.example", false),
            ("src/env.ts", false),
            ("src/environment.rs", false),
            ("docs/secrets-management.md", false),
            ("crates/raum-core/src/doppel/secrets.rs", false),
            ("src/credentials.ts", false),
            ("src/keyboard.rs", false),
            ("monkey.toml", false),
            ("src/ssh/client.rs", false),
            ("README.md", false),
            ("package.json", false),
        ];
        for (path, want) in cases {
            assert_eq!(is_secret_path(Path::new(path)), *want, "{path}");
        }
    }

    /// A gitignore-style glob as the harnesses read it: `**/` is any number
    /// of directories, a trailing `/**` everything below, `*` and `?` stay
    /// inside one path segment.
    fn glob_matches(glob: &str, path: &str) -> bool {
        let mut re = String::from("^");
        let mut rest = glob;
        while let Some(c) = rest.chars().next() {
            if let Some(after) = rest.strip_prefix("**/") {
                re.push_str("(?:[^/]+/)*");
                rest = after;
            } else if rest == "/**" {
                re.push_str("/.+");
                rest = "";
            } else {
                match c {
                    '*' => re.push_str("[^/]*"),
                    '?' => re.push_str("[^/]"),
                    _ => re.push_str(&regex::escape(&c.to_string())),
                }
                rest = &rest[c.len_utf8()..];
            }
        }
        re.push('$');
        Regex::new(&re).unwrap().is_match(path)
    }

    /// The deny globs and `is_secret_path` cannot drift apart: every glob
    /// names only secret files, and every kind of secret file has a glob —
    /// in the project and in the home directory.
    #[test]
    fn secret_path_globs_and_is_secret_path_agree() {
        assert!(glob_matches("**/.env", "a/b/.env"));
        assert!(glob_matches("**/.env", ".env"));
        assert!(glob_matches("**/.ssh/**", ".ssh/id_rsa"));
        assert!(!glob_matches("**/*.pem", "a.pem/x"));
        assert!(!glob_matches("**/credentials.json", "credentials.ts"));

        // Every glob, made concrete, is a secret path.
        for glob in SECRET_PATH_GLOBS {
            assert!(
                glob.starts_with("**/") || glob.starts_with("~/"),
                "{glob}: anchored in the project or the home directory"
            );
            let example = glob
                .replace("**/", "deploy/prod/")
                .replace("/**", "/config")
                .replace('*', "x");
            assert!(glob_matches(glob, &example), "{glob} ~ {example}");
            assert!(is_secret_path(Path::new(&example)), "{glob} ~ {example}");
        }

        // Every kind of secret file is covered by a glob.
        let secrets = [
            ".env",
            "app/.env",
            ".env.local",
            "app/.env.production",
            "certs/server.pem",
            "tls/server.key",
            "client.p12",
            "cert.pfx",
            "id_rsa",
            "id_rsa.pub",
            "keys/id_ed25519",
            ".npmrc",
            "web/.npmrc",
            ".netrc",
            ".pypirc",
            ".git-credentials",
            "infra/prod.tfvars",
            "terraform.tfstate",
            "infra/terraform.tfstate.backup",
            "kubeconfig",
            "deploy/kubeconfig.yaml",
            "credentials",
            "gcp/credentials.json",
            "config/secrets.yml",
            "config/secrets.json",
            ".ssh/id_rsa",
            ".aws/credentials",
            "deploy/.kube/config",
            ".gnupg/pubring.kbx",
            ".docker/config.json",
            "~/.ssh/config",
            "~/.aws/credentials",
            "~/.kube/config",
            "~/.gnupg/pubring.kbx",
            "~/.netrc",
            "~/.npmrc",
            "~/.pypirc",
            "~/.git-credentials",
            "~/.docker/config.json",
            "~/.config/gh/hosts.yml",
            ".envrc",
            "worker/.dev.vars",
            "deploy/prod.env",
            ".pgpass",
            "keys/id_ecdsa",
            "AuthKey_ABC123.p8",
            "android/release.keystore",
            ".azure/msal_token_cache.json",
            "~/.azure/msal_token_cache.json",
            "~/.pgpass",
            "~/.config/gcloud/application_default_credentials.json",
            "~/.config/gcloud/legacy_credentials/a/adc.json",
        ];
        for path in secrets {
            assert!(is_secret_path(Path::new(path)), "{path} is a secret");
            assert!(
                SECRET_PATH_GLOBS.iter().any(|g| glob_matches(g, path)),
                "{path}: no glob denies it"
            );
        }

        // Code and ordinary files stay readable, `.env.example` aside.
        for path in [
            "src/credentials.ts",
            "crates/raum-core/src/doppel/secrets.rs",
            "src/kubeconfig.rs",
            "README.md",
            "config.json",
            "deploy/hosts.yml",
        ] {
            assert!(
                !SECRET_PATH_GLOBS.iter().any(|g| glob_matches(g, path)),
                "{path} is denied"
            );
        }
    }
}
