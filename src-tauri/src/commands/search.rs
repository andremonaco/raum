//! File + terminal-text search commands for the UI's global ⌘⇧F panel.
//!
//! - `search_files_in_path` walks a directory honoring `.gitignore` and
//!   returns ranked filename matches.
//! - `terminal_capture_text` reaches into every live tmux pane so the
//!   scrollback walk covers tmux's whole `history-limit` — beyond what a
//!   native terminal holds, and also for harness TUIs that live in
//!   alternate-screen (which has no scrollback of its own).
//!   With a `query` it greps server-side and ships only matching lines; without
//!   one it returns the raw capture (Copy All, notification snippets).

use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
use serde::Serialize;
use tokio::task::JoinSet;

use crate::state::AppHandleState;

/// One file match returned to the UI.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileHit {
    /// Absolute path on disk.
    pub path: String,
    /// Project-root-relative path, forward-slashed.
    pub rel_path: String,
    /// Basename (file name).
    pub name: String,
    /// Higher = better match.
    pub score: u32,
}

/// Upper bound on results. Keeps render cheap and the IPC payload small.
const MAX_HITS: usize = 200;

/// Upper bound on directory entries visited per walk. [`MAX_HITS`] alone only
/// bounds *matches*, so a query that matches nothing (or almost nothing) would
/// still stat every file in a huge tree. This caps the work regardless of hit
/// rate; a truncated walk just returns fewer results.
const MAX_ENTRIES_VISITED: usize = 50_000;

/// Pure search helper — walks `root` honoring `.gitignore` and returns
/// case-insensitive substring hits for `query`, ranked by basename exact >
/// basename prefix > basename contains > full-path contains, then shorter
/// relative paths first. Split from the command so tests can call it directly.
pub fn find_files_in(root: &Path, query: &str) -> Vec<FileHit> {
    let needle = query.trim();
    if needle.is_empty() {
        return Vec::new();
    }
    let needle_lc = needle.to_lowercase();
    let mut hits: Vec<FileHit> = Vec::new();

    let walker = WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(true)
        .follow_links(false)
        .build();

    // Not stopped at `MAX_HITS` matches: the walk order says nothing about
    // rank, so the first 200 path-only matches would hide the exact file name
    // further on. [`MAX_ENTRIES_VISITED`] bounds the walk either way.
    for (visited, dent) in walker.enumerate() {
        if visited >= MAX_ENTRIES_VISITED {
            break;
        }
        let dent = match dent {
            Ok(d) => d,
            Err(_) => continue,
        };
        if !dent.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = dent.path();
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let name_lc = name.to_lowercase();
        let rel_lc = rel.to_lowercase();

        let score: u32 = if name_lc == needle_lc {
            100
        } else if name_lc.starts_with(&needle_lc) {
            70
        } else if name_lc.contains(&needle_lc) {
            50
        } else if rel_lc.contains(&needle_lc) {
            20
        } else {
            continue;
        };

        hits.push(FileHit {
            path: path.to_string_lossy().into_owned(),
            rel_path: rel,
            name: name.to_string(),
            score,
        });
        // Keep memory bounded on a query that matches nearly everything.
        if hits.len() >= MAX_HITS * 4 {
            keep_best(&mut hits);
        }
    }

    keep_best(&mut hits);
    hits
}

/// Rank `hits` (best first) and drop all but the best [`MAX_HITS`].
fn keep_best(hits: &mut Vec<FileHit>) {
    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then(a.rel_path.len().cmp(&b.rel_path.len()))
    });
    hits.truncate(MAX_HITS);
}

/// Search files under an arbitrary directory path. Used by the frontend to
/// search each git worktree independently when the project has multiple
/// worktrees checked out at different paths.
#[tauri::command]
pub async fn search_files_in_path(path: String, query: String) -> Result<Vec<FileHit>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = PathBuf::from(&path);
        if !root.is_dir() {
            return Err(format!("not a directory: {}", root.display()));
        }
        Ok(find_files_in(&root, &query))
    })
    .await
    .map_err(|e| format!("search_files_in_path join: {e}"))?
}

/// Plain-text scrollback for one tmux session. Fields are already UTF-8 and
/// free of ANSI escapes, so the frontend can split on `\n` directly.
///
/// When the request carried a `query`, `normal`/`alternate` are left empty and
/// only `matches` is populated — a 100k-line capture per pane per keystroke is
/// far too much to serialise through IPC just to run `indexOf` in JS.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneTextHit {
    /// The tmux session id the capture came from.
    pub session_id: String,
    /// Full normal-buffer history as plain text. Empty when `query` was given.
    pub normal: String,
    /// Current alternate-screen frame as plain text, when one is active.
    /// `None` when `query` was given.
    pub alternate: Option<String>,
    /// Server-side grep results. Empty when no `query` was given.
    pub matches: Vec<PaneLineMatch>,
}

/// One matching scrollback line. `col`/`length` are UTF-16 code-unit offsets so
/// the frontend can slice `line` with them directly.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneLineMatch {
    /// Index of the line within its capture, counting from the top.
    pub row: usize,
    pub col: usize,
    pub length: usize,
    pub line: String,
    /// `"tmux-history"` (normal buffer) or `"tmux-live"` (alt-screen frame).
    pub buffer: &'static str,
}

/// Hard cap per pane, mirroring the frontend's own per-session cap: once eight
/// lines match there is nothing to gain from scanning further back.
const MAX_MATCHES_PER_SESSION: usize = 8;

/// How far back from the newest line we grep. Recent output is what a ⌘F is
/// nearly always after. A grep without an explicit `lines` captures exactly
/// this many history rows (plus the screen), so tmux never prints history the
/// grep would not read.
const MAX_SCAN_LINES: usize = 10_000;

/// A search query and how it matches: case-insensitively, by the rules of a
/// JavaScript `RegExp` with the `i` flag and no `u` flag — what the
/// frontend's find (`frontend/src/lib/textSearch.ts`) uses — so a pane drawn
/// natively (searched here) and a web pane find the same text.
///
/// Those rules compare UTF-16 code units after `Canonicalize`: a unit maps
/// to its simple upper case when that is one unit, except that a non-ASCII
/// unit never maps into ASCII (`ſ` is not `s`, the Kelvin sign is not `k`).
/// A match therefore has the query's length in UTF-16 units, and its column
/// is an offset into the original line.
struct Needle {
    /// The query lower-cased, when it is all ASCII: by the rule above an
    /// ASCII unit matches only ASCII units, so the old byte search on an
    /// ASCII-lower-cased line is exact (and fast).
    ascii: Option<String>,
    /// Otherwise the query's characters, each [`fold`]ed.
    folded: Vec<char>,
    /// The query's length in UTF-16 units: every match's `length`.
    utf16_len: usize,
}

/// `Canonicalize` (ECMAScript, `i` without `u`) of one character. Characters
/// outside the BMP are two units there, and a lone surrogate maps to itself,
/// so they only ever match themselves.
fn fold(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_uppercase();
    }
    if u32::from(c) > 0xFFFF {
        return c;
    }
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) if !u.is_ascii() && u32::from(u) <= 0xFFFF => u,
        _ => c,
    }
}

impl Needle {
    fn new(query: &str) -> Option<Self> {
        if query.is_empty() {
            return None;
        }
        Some(Self {
            ascii: query.is_ascii().then(|| query.to_ascii_lowercase()),
            folded: query.chars().map(fold).collect(),
            utf16_len: query.encode_utf16().count(),
        })
    }

    /// Byte offsets of the non-overlapping matches in `line`, left to right.
    /// `scratch` is reused between lines.
    fn find_all(&self, line: &str, scratch: &mut Vec<(usize, char)>, out: &mut Vec<usize>) {
        out.clear();
        if let Some(needle) = &self.ascii {
            let hay = line.to_ascii_lowercase();
            let mut from = 0usize;
            while let Some(at) = hay[from..].find(needle.as_str()) {
                out.push(from + at);
                from += at + needle.len();
                if from >= hay.len() {
                    break;
                }
            }
            return;
        }
        // The query has a non-ASCII character, which can only match a
        // non-ASCII one: an all-ASCII line (most terminal output) has no
        // match, and costs one pass over its bytes.
        if line.is_ascii() || line.len() < self.folded.len() {
            return;
        }
        scratch.clear();
        scratch.extend(line.char_indices().map(|(at, c)| (at, fold(c))));
        let n = self.folded.len();
        let mut i = 0usize;
        while i + n <= scratch.len() {
            if scratch[i..i + n]
                .iter()
                .zip(&self.folded)
                .all(|((_, h), q)| h == q)
            {
                out.push(scratch[i].0);
                i += n;
            } else {
                i += 1;
            }
        }
    }
}

/// Newest-first substring grep, appending into `out` until the per-session cap
/// is hit. `first_row` is the row of `text`'s first line in the pane's whole
/// history, so rows read the same whether the capture was bounded or not.
fn grep_capture(
    text: &str,
    needle: &Needle,
    first_row: usize,
    buffer: &'static str,
    out: &mut Vec<PaneLineMatch>,
) {
    let lines: Vec<&str> = text.lines().collect();
    let stop_at = lines.len().saturating_sub(MAX_SCAN_LINES);
    let mut scratch = Vec::new();
    let mut hits = Vec::new();
    for row in (stop_at..lines.len()).rev() {
        if out.len() >= MAX_MATCHES_PER_SESSION {
            return;
        }
        let line = lines[row];
        needle.find_all(line, &mut scratch, &mut hits);
        for &byte in &hits {
            out.push(PaneLineMatch {
                row: first_row + row,
                col: line[..byte].encode_utf16().count(),
                length: needle.utf16_len,
                line: line.to_string(),
                buffer,
            });
            if out.len() >= MAX_MATCHES_PER_SESSION {
                return;
            }
        }
    }
}

/// History rows captured for one request: `lines` when given; otherwise, for
/// a grep, the rows the grep scans ([`MAX_SCAN_LINES`] — the capture is
/// plain text without `-J`, one line per row, so the grep's window lies
/// inside it and its results are what a whole-history capture gives); for a
/// raw capture, the whole history, as before.
fn history_rows(lines: Option<u32>, grep: bool) -> Option<u32> {
    lines.or_else(|| grep.then(|| u32::try_from(MAX_SCAN_LINES).unwrap_or(u32::MAX)))
}

/// Capture plain-text scrollback for a batch of tmux sessions. Each id is
/// captured in its own blocking task (tmux CLI is sync) so a slow pane
/// doesn't serialise the whole batch; ids that error out (stale session,
/// killed pane, socket gone) are dropped silently rather than failing the
/// request — the frontend just won't see a result for them.
///
/// Pass `query` to grep in-process and get back only matching lines; omit it to
/// get the raw capture text. `lines` limits the capture to that many history
/// rows above the screen (`capture-pane -S -N`); without it a grep captures
/// the 10 000 rows it scans and a raw capture the whole history.
#[tauri::command]
pub async fn terminal_capture_text(
    session_ids: Vec<String>,
    query: Option<String>,
    lines: Option<u32>,
    state: tauri::State<'_, AppHandleState>,
) -> Result<Vec<PaneTextHit>, String> {
    if session_ids.is_empty() {
        return Ok(Vec::new());
    }
    let needle = query
        .as_deref()
        .and_then(Needle::new)
        .map(std::sync::Arc::new);
    let history = history_rows(lines, needle.is_some());
    let tmux = state.tmux.clone();
    let mut set: JoinSet<Option<PaneTextHit>> = JoinSet::new();
    for id in session_ids {
        let tmux = tmux.clone();
        let needle = needle.clone();
        set.spawn_blocking(move || {
            let snap = tmux.capture_pane_text_tail(&id, history).ok()?;
            let Some(needle) = needle else {
                return Some(PaneTextHit {
                    session_id: id,
                    normal: snap.normal,
                    alternate: snap.alternate,
                    matches: Vec::new(),
                });
            };
            let mut matches = Vec::new();
            grep_capture(
                &snap.normal,
                &needle,
                snap.normal_first_row,
                "tmux-history",
                &mut matches,
            );
            if let Some(alt) = &snap.alternate {
                grep_capture(
                    alt,
                    &needle,
                    snap.alternate_first_row,
                    "tmux-live",
                    &mut matches,
                );
            }
            Some(PaneTextHit {
                session_id: id,
                normal: String::new(),
                alternate: None,
                matches,
            })
        });
    }
    let mut out = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok(Some(hit)) = res {
            out.push(hit);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn touch(dir: &Path, rel: &str) {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, "").unwrap();
    }

    #[test]
    fn returns_empty_for_blank_query() {
        let src = tempdir().unwrap();
        touch(src.path(), "main.rs");
        assert!(find_files_in(src.path(), "   ").is_empty());
    }

    #[test]
    fn ranks_basename_above_path_contains() {
        let src = tempdir().unwrap();
        touch(src.path(), "foo.rs");
        touch(src.path(), "nested/also_foo.rs");
        touch(src.path(), "other/bar.rs");

        let hits = find_files_in(src.path(), "foo");
        assert!(!hits.is_empty());
        assert_eq!(hits[0].name, "foo.rs");
    }

    #[test]
    fn honors_gitignore() {
        let src = tempdir().unwrap();
        fs::create_dir_all(src.path().join(".git")).unwrap();
        fs::write(src.path().join(".gitignore"), "ignored.rs\n").unwrap();
        touch(src.path(), "visible.rs");
        touch(src.path(), "ignored.rs");

        let hits = find_files_in(src.path(), "rs");
        let names: Vec<_> = hits.iter().map(|h| h.name.as_str()).collect();
        assert!(names.contains(&"visible.rs"));
        assert!(!names.contains(&"ignored.rs"));
    }

    fn grep(text: &str, query: &str) -> Vec<PaneLineMatch> {
        let mut out = Vec::new();
        grep_capture(
            text,
            &Needle::new(query).expect("query"),
            0,
            "tmux-live",
            &mut out,
        );
        out
    }

    /// What the frontend would slice out of the line for a hit.
    fn sliced(hit: &PaneLineMatch) -> String {
        let units: Vec<u16> = hit.line.encode_utf16().collect();
        String::from_utf16_lossy(&units[hit.col..hit.col + hit.length])
    }

    #[test]
    fn grep_is_newest_first_case_insensitive_and_capped() {
        let text = (0..20)
            .map(|i| format!("line {i} ERROR here"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut out = Vec::new();
        let needle = Needle::new("error").expect("query");
        grep_capture(&text, &needle, 0, "tmux-history", &mut out);
        assert_eq!(out.len(), MAX_MATCHES_PER_SESSION);
        assert_eq!(out[0].row, 19, "newest line first");
        assert_eq!(out[0].col, 8);
        assert_eq!(out[0].length, 5);
        assert_eq!(out[0].buffer, "tmux-history");
    }

    #[test]
    fn grep_reports_utf16_columns_and_all_hits_per_line() {
        // "über " is 5 UTF-16 units but 6 bytes — col must be the former so the
        // frontend's `line.slice(col, col + length)` lands on the match.
        let out = grep("über ab ab", "ab");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].col, 5);
        assert_eq!(out[1].col, 8);
    }

    /// A bounded capture starts part-way into the history: rows are still
    /// counted from the history's first row.
    #[test]
    fn grep_rows_count_from_the_whole_history() {
        let mut out = Vec::new();
        let needle = Needle::new("x").expect("query");
        grep_capture("a\nx\nb", &needle, 500, "tmux-history", &mut out);
        assert_eq!(out[0].row, 501);
    }

    /// Non-ASCII queries fold like the frontend's `RegExp(…, "gi")`: the
    /// same text matches in a natively drawn pane as in a web pane.
    #[test]
    fn grep_folds_unicode_case_like_the_frontend() {
        // Precomposed letters spelled out, so the test does not depend on
        // how this file's text is normalized.
        for (line, query, found) in [
            ("Gr\u{f6}\u{df}e \u{dc}BER alles", "\u{fc}ber", "\u{dc}BER"),
            ("\u{c9}COLE", "\u{e9}cole", "\u{c9}COLE"),
            ("ПРИВЕТ мир", "привет", "ПРИВЕТ"),
            // Final (ς) and medial (σ) sigma both fold to Σ.
            ("ΟΔΟΣ", "οδος", "ΟΔΟΣ"),
            ("λογος", "ΛΟΓΟΣ", "λογος"),
            // A titlecase digraph folds with its upper and lower case.
            ("\u{1c5}ep", "\u{1c6}ep", "\u{1c5}ep"),
            // An emoji before the hit: two UTF-16 units, one character.
            (
                "\u{1f600} Sm\u{f6}rg\u{e5}sbord",
                "SM\u{d6}RG\u{c5}S",
                "Sm\u{f6}rg\u{e5}s",
            ),
        ] {
            let out = grep(line, query);
            assert_eq!(out.len(), 1, "{query:?} in {line:?}");
            assert_eq!(sliced(&out[0]), found, "{query:?} in {line:?}");
            assert_eq!(out[0].length, query.encode_utf16().count());
        }
        // Several hits on one line, non-overlapping, left to right.
        let out = grep("\u{e4}\u{e4}\u{e4}", "\u{c4}\u{c4}");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].col, 0);
        let out = grep("\u{e4} ab \u{c4}", "\u{e4}");
        assert_eq!(out.iter().map(|h| h.col).collect::<Vec<_>>(), vec![0, 5]);
    }

    /// Where JavaScript's case-insensitive match (no `u` flag) does NOT fold,
    /// neither does the grep: a one-to-many upper case (ß → SS), a non-ASCII
    /// letter whose upper case is ASCII (ſ → S, ı → I), the Kelvin sign and
    /// a dotted capital I are their own.
    #[test]
    fn grep_does_not_fold_what_the_frontend_does_not() {
        for (line, query) in [
            ("STRASSE", "stra\u{df}e"),
            ("stra\u{1e9e}e", "stra\u{df}e"),
            ("sun", "\u{17f}un"),
            ("\u{17f}un", "sun"),
            ("ink", "\u{131}nk"),
            ("\u{212a}elvin", "kelvin"),
            ("\u{130}stanbul", "istanbul"),
        ] {
            assert!(grep(line, query).is_empty(), "{query:?} in {line:?}");
        }
        // Each still matches itself.
        assert_eq!(grep("stra\u{df}e", "STRA\u{df}E").len(), 1);
        assert_eq!(grep("\u{17f}un", "\u{17f}UN").len(), 1);
    }

    /// The non-ASCII path skips ASCII lines outright; a capture the size of
    /// the scan window, full of box drawing (agent TUIs), stays fast.
    #[test]
    fn grep_with_a_non_ascii_query_over_a_full_window() {
        use std::fmt::Write as _;
        let mut text = String::new();
        for i in 0..MAX_SCAN_LINES {
            if i % 2 == 0 {
                let _ = writeln!(text, "plain ascii output line {i} with some words");
            } else {
                let _ = writeln!(
                    text,
                    "│ ╭──── ⏺ r\u{e9}sum\u{e9} {i} ───────────────────────╮ │"
                );
            }
        }
        text.push_str("the hit: R\u{c9}SUM\u{c9} FINAL\n");
        let start = std::time::Instant::now();
        let out = grep(&text, "r\u{e9}sum\u{e9} final");
        let elapsed = start.elapsed();
        assert_eq!(out.len(), 1);
        assert_eq!(sliced(&out[0]), "R\u{c9}SUM\u{c9} FINAL");
        eprintln!(
            "non-ASCII grep over {} lines: {elapsed:?}",
            MAX_SCAN_LINES + 1
        );
    }

    #[test]
    fn a_grep_captures_only_what_it_scans_unless_told_otherwise() {
        assert_eq!(history_rows(None, true), Some(10_000));
        assert_eq!(history_rows(None, false), None);
        assert_eq!(history_rows(Some(50), true), Some(50));
        assert_eq!(history_rows(Some(0), false), Some(0));
    }

    /// More than [`MAX_HITS`] weak matches ahead of the exact one in walk
    /// order must not push the exact one out.
    #[test]
    fn the_best_match_survives_many_weaker_ones() {
        let src = tempdir().unwrap();
        for i in 0..(MAX_HITS * 5) {
            touch(src.path(), &format!("a-needle-dir/file-{i}.rs"));
        }
        touch(src.path(), "z/needle");
        let hits = find_files_in(src.path(), "needle");
        assert_eq!(hits.len(), MAX_HITS);
        assert_eq!(hits[0].rel_path, "z/needle");
    }

    #[test]
    fn caps_results_at_max_hits() {
        let src = tempdir().unwrap();
        for i in 0..(MAX_HITS + 10) {
            touch(src.path(), &format!("file-{i}.rs"));
        }
        let hits = find_files_in(src.path(), "file");
        assert_eq!(hits.len(), MAX_HITS);
    }
}
