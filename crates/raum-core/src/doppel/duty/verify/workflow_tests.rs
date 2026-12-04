//! Which workflows are known to run a check (plan 40, 3.7): a line scan of
//! the workflow files, never a guess.

use super::workflows_running;

/// `(check key, workflow files, the workflows named, why)`.
type Case<'a> = (&'a str, &'a [(String, String)], &'a [&'a str], &'a str);

fn file(path: &str, text: &str) -> Vec<(String, String)> {
    vec![(path.to_string(), text.to_string())]
}

const BLOCK: &str = "\
name: CI
on: [push, pull_request]
jobs:
  build:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - name: Test
        run: |
          cargo build --locked
          cargo test --workspace
";

const NAMED: &str = "\
name: Browser
jobs:
  e2e:
    runs-on: macos-latest
    steps:
      - name: Install
        run: bun install
      - name: Playwright
        run: bun run test:e2e
  lint:
    steps:
      - name: Clippy
        run: cargo clippy -- -D warnings
";

const UNNAMED: &str = "\
on: push
jobs:
  checks:
    steps:
      - run: cargo test # all of them
";

#[test]
fn workflows_running_table() {
    let ci = file(".github/workflows/ci.yml", BLOCK);
    let browser = file(".github/workflows/browser.yml", NAMED);
    let unnamed = file(".github/workflows/checks.yaml", UNNAMED);
    let cases: &[Case<'_>] = &[
        // A command in a `run: |` block.
        ("cargo test", &ci, &["CI"], "command in a run block"),
        ("cargo build", &ci, &["CI"], "another line of the block"),
        // A command on a `run:` line; the workflow named by its path.
        (
            "cargo test",
            &unnamed,
            &[".github/workflows/checks.yaml"],
            "run line, no name",
        ),
        // A job id, with or without a trailing "s".
        ("e2e", &browser, &["Browser"], "job id"),
        ("e2es", &browser, &["Browser"], "job id, plural"),
        // A step name.
        ("playwright", &browser, &["Browser"], "step name"),
        (
            "clippy",
            &browser,
            &["Browser"],
            "step name and command word",
        ),
        // A job id or step name that is a generic word still names it.
        (
            "check",
            &unnamed,
            &[".github/workflows/checks.yaml"],
            "job id `checks`",
        ),
        ("build", &ci, &["CI"], "job id `build`"),
        ("test", &ci, &["CI"], "step name `Test`"),
        // A generic word alone in a command line is no evidence.
        ("test", &unnamed, &[], "a bare generic word in a command"),
        ("ci", &ci, &[], "a bare generic word"),
        // No match.
        ("bun run test:unit", &browser, &[], "no such command"),
        ("e2e", &ci, &[], "no such job"),
        ("", &ci, &[], "no key"),
    ];
    for (key, files, want, why) in cases {
        let got = workflows_running(key, files);
        assert_eq!(got, *want, "{why}: `{key}`");
    }
}

#[test]
fn each_workflow_is_named_once_in_file_order() {
    let mut files = file(".github/workflows/ci.yml", BLOCK);
    files.extend(file(".github/workflows/checks.yaml", UNNAMED));
    files.extend(file(".github/workflows/again.yml", BLOCK));
    assert_eq!(
        workflows_running("cargo test", &files),
        ["CI", ".github/workflows/checks.yaml"]
    );
}
