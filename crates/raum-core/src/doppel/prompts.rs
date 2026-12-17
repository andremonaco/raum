//! doppel's instructions, as plain text files in `prompts/`, compiled in.
//! Which run reads which file is in `prompts/README.md`.
//!
//! A file holds blocks: each starts on a line `<!-- name -->` and runs to
//! the next such line. [`block_of`] takes one out, without the blank lines
//! around it; code adds the line breaks between blocks. `{name}` in a block
//! is filled by [`fill`] with what code computed for the run. Rust keeps
//! only how the blocks are put together with the project's data.

/// One prompt file, by its name in `prompts/`.
macro_rules! prompt_file {
    ($name:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/doppel/prompts/",
            $name
        ))
    };
}

pub(crate) const REPLY_DETAIL: &str = prompt_file!("reply_detail.md");
pub(crate) const RELEASE: &str = prompt_file!("release.md");
pub(crate) const LOOK: &str = prompt_file!("look.md");
pub(crate) const OUTSIDE: &str = prompt_file!("outside.md");
pub(crate) const CHAT_INGEST: &str = prompt_file!("chat_ingest.md");
pub(crate) const CHAT_REPLY: &str = prompt_file!("chat_reply.md");
pub(crate) const STUDY: &str = prompt_file!("study.md");
pub(crate) const REFLECT: &str = prompt_file!("reflect.md");
pub(crate) const FOCUS: &str = prompt_file!("focus.md");
pub(crate) const SCOUT: &str = prompt_file!("scout.md");
pub(crate) const RESEARCH: &str = prompt_file!("research.md");
pub(crate) const FIX: &str = prompt_file!("fix.md");
pub(crate) const DUTY: &str = prompt_file!("duty.md");

/// `block!(LOOK, "job")`: [`block_of`] one of the files above, evaluated
/// at compile time wherever it is used.
macro_rules! block {
    ($file:ident, $name:literal) => {
        const { $crate::doppel::prompts::block_of($crate::doppel::prompts::$file, $name) }
    };
}
pub(crate) use block;

/// The system prompt of a run doppel makes as itself: the identity
/// ([`super::prompt::IDENTITY`]), a blank line, then `$run`, what this run
/// can do. A `&'static str`, built at compile time.
macro_rules! as_doppel {
    ($run:expr) => {{
        const RUN: &str = $run;
        const BYTES: [u8; $crate::doppel::prompt::IDENTITY.len() + 2 + RUN.len()] =
            $crate::doppel::prompts::joined($crate::doppel::prompt::IDENTITY, RUN);
        match ::core::str::from_utf8(&BYTES) {
            Ok(text) => text,
            Err(_) => panic!("a prompt file is not UTF-8"),
        }
    }};
}
pub(crate) use as_doppel;

/// `a`, a blank line and `b`, as the bytes of [`as_doppel!`].
pub(crate) const fn joined<const N: usize>(a: &str, b: &str) -> [u8; N] {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    assert!(a.len() + 2 + b.len() == N, "joined: wrong length");
    let mut out = [0u8; N];
    let mut i = 0;
    while i < a.len() {
        out[i] = a[i];
        i += 1;
    }
    out[i] = b'\n';
    out[i + 1] = b'\n';
    let mut j = 0;
    while j < b.len() {
        out[a.len() + 2 + j] = b[j];
        j += 1;
    }
    out
}

const OPEN: &[u8] = b"<!-- ";
const CLOSE: &[u8] = b" -->";

/// Whether `bytes` holds `pattern` at `at`.
const fn holds(bytes: &[u8], at: usize, pattern: &[u8]) -> bool {
    if at + pattern.len() > bytes.len() {
        return false;
    }
    let mut i = 0;
    while i < pattern.len() {
        if bytes[at + i] != pattern[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Whether a line `<!-- …` starts at `at`.
const fn marker_at(bytes: &[u8], at: usize) -> bool {
    (at == 0 || bytes[at - 1] == b'\n') && holds(bytes, at, OPEN)
}

/// Block `name` of `file`, without the blank lines around it. Evaluated
/// where a `const` is defined, so a block that is not there stops the
/// build.
pub(crate) const fn block_of(file: &'static str, name: &str) -> &'static str {
    let bytes = file.as_bytes();
    let name = name.as_bytes();
    let mut at = 0;
    let start = loop {
        assert!(at < bytes.len(), "no such block in the prompt file");
        let end = at + OPEN.len() + name.len();
        if marker_at(bytes, at)
            && holds(bytes, at + OPEN.len(), name)
            && holds(bytes, end, CLOSE)
            && (end + CLOSE.len() == bytes.len() || bytes[end + CLOSE.len()] == b'\n')
        {
            break end + CLOSE.len();
        }
        at += 1;
    };
    let mut end = start;
    while end < bytes.len() && !marker_at(bytes, end) {
        end += 1;
    }
    let mut from = start;
    while from < end && bytes[from] == b'\n' {
        from += 1;
    }
    while end > from && bytes[end - 1] == b'\n' {
        end -= 1;
    }
    let (_, rest) = bytes.split_at(from);
    let (text, _) = rest.split_at(end - from);
    match core::str::from_utf8(text) {
        Ok(text) => text,
        Err(_) => panic!("a prompt file is not UTF-8"),
    }
}

/// `template` with each `{name}` replaced by its value in `args`, in one
/// pass: a value is never read for placeholders. Any other brace stays as
/// it is (the JSON in an example answer). In debug builds a placeholder
/// without a value, or a value without a placeholder, panics, so a test
/// that renders the prompt catches a mismatch between file and code.
pub(crate) fn fill(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len() + 256);
    let mut used = vec![false; args.len()];
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let len = after
            .find(|c: char| !(c.is_ascii_lowercase() || c == '_'))
            .unwrap_or(after.len());
        if len > 0 && after[len..].starts_with('}') {
            let name = &after[..len];
            if let Some(k) = args.iter().position(|(key, _)| *key == name) {
                out.push_str(args[k].1);
                used[k] = true;
                rest = &after[len + 1..];
                continue;
            }
            debug_assert!(false, "`{{{name}}}` has no value");
        }
        out.push('{');
        rest = after;
    }
    out.push_str(rest);
    debug_assert!(used.iter().all(|u| *u), "a value has no placeholder");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str =
        "# Title\n\nAbout it.\n\n<!-- one -->\nFirst {x}.\n\n<!-- two.b -->\n\nSecond\nline.\n\n";

    #[test]
    fn a_block_is_its_lines_between_markers() {
        assert_eq!(block_of(FILE, "one"), "First {x}.");
        assert_eq!(block_of(FILE, "two.b"), "Second\nline.");
    }

    #[test]
    #[should_panic(expected = "no such block")]
    fn a_missing_block_panics() {
        let _ = block_of(FILE, "two");
    }

    #[test]
    fn fill_replaces_placeholders_once_and_leaves_other_braces() {
        let text = fill(
            "{a} and {b}; {\"reply\": null}",
            &[("a", "{b}"), ("b", "two")],
        );
        assert_eq!(text, "{b} and two; {\"reply\": null}");
    }

    #[test]
    #[should_panic(expected = "has no value")]
    fn a_placeholder_without_a_value_panics_in_tests() {
        let _ = fill("{a}", &[]);
    }

    #[test]
    fn every_file_has_its_blocks_and_no_stray_marker() {
        for file in [
            LOOK,
            OUTSIDE,
            CHAT_INGEST,
            CHAT_REPLY,
            STUDY,
            REFLECT,
            FOCUS,
            SCOUT,
            RESEARCH,
            FIX,
            DUTY,
        ] {
            assert!(file.contains("\n<!-- "), "{file}");
            for line in file.lines().filter(|l| l.contains("<!--")) {
                assert!(
                    line.starts_with("<!-- ") && line.ends_with(" -->"),
                    "a marker is a line of its own: {line}"
                );
            }
        }
    }
}
