//! Where a line the developer keeps telling their agents is written down
//! (plan 70 §3.1, L4a): the project's instruction file that most of the
//! agents they use read, directly or through an import. What each harness
//! reads comes from the harness contract
//! ([`HeadlessHarness::project_instruction_files`],
//! [`HeadlessHarness::instruction_import`]); nothing here matches on a
//! harness.
//!
//! A line the developer wrote down in two projects may go into their own
//! instruction files (plan 70 L9): there only inside a block marked as
//! raum's ([`insert_in_raum_block`], [`remove_from_raum_block`]), so it
//! merges with what they wrote and can be taken out again.
//!
//! Pure apart from reading the candidate files: nothing here writes.

use std::io::Read;
use std::path::Path;

use super::harness::HeadlessHarness;
use crate::agent::AgentKind;

/// The file written to when no instruction file is read yet, and the one
/// picked on a tie.
pub const NEW_TARGET: &str = "AGENTS.md";

/// The heading a line goes under when the file has no section about
/// conventions, rules or guidelines.
pub const CONVENTIONS_HEADING: &str = "## Conventions";

/// The most of an instruction file read.
const MAX_READ_BYTES: u64 = 256 * 1024;

/// The instruction file a line would be written to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstructionTarget {
    /// Relative to the project root, `/`-separated.
    pub path: String,
    /// Whether it exists now (else it would be created).
    pub exists: bool,
    /// The harnesses in use that read it, directly or through an import.
    pub readers: Vec<AgentKind>,
    /// The harnesses in use that do not.
    pub unseen_by: Vec<AgentKind>,
    /// Its text now; empty when it does not exist.
    pub text: String,
}

/// The instruction file most of the harnesses `in_use` read, directly or
/// through an import, among the files any of them reads and `AGENTS.md`.
/// An existing file wins over a new one with as many readers, `AGENTS.md`
/// any other tie; with nothing read yet it is a new `AGENTS.md`. Only plain
/// files count (a symlink could point anywhere).
pub fn instruction_target(root: &Path, in_use: &[&dyn HeadlessHarness]) -> InstructionTarget {
    let mut candidates: Vec<&'static str> = vec![NEW_TARGET];
    for h in in_use {
        for tier in h.project_instruction_files() {
            for name in *tier {
                if !candidates.contains(name) && is_file(root, name) {
                    candidates.push(name);
                }
            }
        }
    }
    let existing: Vec<&str> = candidates
        .iter()
        .copied()
        .filter(|c| is_file(root, c))
        .collect();
    let mut best: Option<(usize, InstructionTarget)> = None;
    for (order, candidate) in candidates.iter().copied().enumerate() {
        let exists = existing.contains(&candidate);
        let mut present = existing.clone();
        if !exists {
            present.push(candidate);
        }
        let mut readers: Vec<AgentKind> = Vec::new();
        for h in in_use {
            if !readers.contains(&h.kind()) && reads(*h, root, &present, candidate) {
                readers.push(h.kind());
            }
        }
        let better = best.as_ref().is_none_or(|(best_order, b)| {
            (
                readers.len(),
                exists,
                candidate == NEW_TARGET,
                std::cmp::Reverse(order),
            ) > (
                b.readers.len(),
                b.exists,
                b.path == NEW_TARGET,
                std::cmp::Reverse(*best_order),
            )
        });
        if better {
            let mut unseen_by: Vec<AgentKind> = Vec::new();
            for h in in_use {
                if !readers.contains(&h.kind()) && !unseen_by.contains(&h.kind()) {
                    unseen_by.push(h.kind());
                }
            }
            best = Some((
                order,
                InstructionTarget {
                    path: candidate.to_string(),
                    exists,
                    readers,
                    unseen_by,
                    text: if exists {
                        read(root, candidate)
                    } else {
                        String::new()
                    },
                },
            ));
        }
    }
    best.map(|(_, t)| t).unwrap_or_default()
}

/// The files `h` reads directly when the files `present` exist: every one of
/// the first tier that has one.
fn direct<'a>(h: &dyn HeadlessHarness, present: &[&'a str]) -> Vec<&'a str> {
    for tier in h.project_instruction_files() {
        let found: Vec<&'a str> = present
            .iter()
            .copied()
            .filter(|p| tier.contains(p))
            .collect();
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

/// Whether `h` reads `path` when the files `present` exist: directly, or
/// through an import in a file it reads directly.
fn reads(h: &dyn HeadlessHarness, root: &Path, present: &[&str], path: &str) -> bool {
    let direct = direct(h, present);
    if direct.contains(&path) {
        return true;
    }
    let Some(prefix) = h.instruction_import() else {
        return false;
    };
    direct
        .iter()
        .any(|file| imports(&read(root, file), prefix, path))
}

/// Whether `text` pulls in `path` with `prefix` (`@AGENTS.md`,
/// `@./AGENTS.md`), outside code blocks and code spans.
#[must_use]
pub fn imports(text: &str, prefix: &str, path: &str) -> bool {
    let mut fenced = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        for word in line.split_whitespace() {
            let Some(rest) = word.strip_prefix(prefix) else {
                continue;
            };
            let rest = rest.trim_end_matches([',', ';', ':', ')', ']', '>', '"', '\'']);
            let rest = rest.strip_suffix('.').unwrap_or(rest);
            let rest = rest.strip_prefix("./").unwrap_or(rest);
            if rest == path {
                return true;
            }
        }
    }
    false
}

/// `rel` under `root` is a plain file (not a symlink, not a folder).
fn is_file(root: &Path, rel: &str) -> bool {
    std::fs::symlink_metadata(root.join(rel)).is_ok_and(|m| m.file_type().is_file())
}

/// The first [`MAX_READ_BYTES`] of `rel` under `root`, or empty.
fn read(root: &Path, rel: &str) -> String {
    if !is_file(root, rel) {
        return String::new();
    }
    let mut bytes = Vec::new();
    let _ =
        std::fs::File::open(root.join(rel)).map(|f| f.take(MAX_READ_BYTES).read_to_end(&mut bytes));
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `text` as compared for "already written": lower case, words only, one
/// space between them.
#[must_use]
pub fn normalized(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_lowercase().next().unwrap_or(c)
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether `existing` already says `line`, whatever its case, spacing or
/// punctuation.
#[must_use]
pub fn already_written(existing: &str, line: &str) -> bool {
    let line = normalized(line);
    !line.is_empty() && format!(" {} ", normalized(existing)).contains(&format!(" {line} "))
}

/// The line as one list item: one line, no leading bullet.
#[must_use]
pub fn one_line(line: &str) -> String {
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    line.trim_start_matches(['-', '*', '+', ' '])
        .trim()
        .to_string()
}

/// `existing` with `- {line}` added at the end of the first section whose
/// heading names conventions, rules or guidelines, else under a new
/// [`CONVENTIONS_HEADING`] at the end. `None` when it already says it, or
/// the line is empty.
#[must_use]
pub fn insert_line(existing: &str, line: &str) -> Option<String> {
    let line = one_line(line);
    if line.is_empty() || already_written(existing, &line) {
        return None;
    }
    let item = format!("- {line}");
    let lines: Vec<&str> = existing.lines().collect();
    if let Some((start, end)) = section(&lines) {
        // After the section's last line that is not blank.
        let last = (start + 1..end)
            .rev()
            .find(|&i| !lines[i].trim().is_empty())
            .unwrap_or(start);
        let mut out: Vec<String> = lines[..=last].iter().map(|l| (*l).to_string()).collect();
        if last == start || !is_list_item(lines[last]) {
            out.push(String::new());
        }
        out.push(item);
        if end < lines.len() {
            out.push(String::new());
            let rest = lines[last + 1..].iter().skip_while(|l| l.trim().is_empty());
            out.extend(rest.map(|l| (*l).to_string()));
        }
        let mut text = out.join("\n");
        text.push('\n');
        return Some(text);
    }
    let mut text = existing.trim_end().to_string();
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(CONVENTIONS_HEADING);
    text.push_str("\n\n");
    text.push_str(&item);
    text.push('\n');
    Some(text)
}

/// The first section about conventions, rules or guidelines: its heading's
/// line and the line after its own text (the next heading of any level, or
/// the end), so a line never lands under a subsection. Headings inside code
/// blocks do not count.
fn section(lines: &[&str]) -> Option<(usize, usize)> {
    let headings = headings(lines);
    let at = headings.iter().copied().find(|&i| {
        let title = lines[i].trim_start_matches('#').to_lowercase();
        ["convention", "rule", "guideline"]
            .iter()
            .any(|w| title.contains(w))
    })?;
    let end = headings
        .iter()
        .copied()
        .find(|&i| i > at)
        .unwrap_or(lines.len());
    Some((at, end))
}

/// The line of every Markdown heading outside code blocks.
fn headings(lines: &[&str]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut fenced = false;
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let level = line.chars().take_while(|&c| c == '#').count();
        if (1..=6).contains(&level) && line[level..].starts_with(' ') {
            out.push(i);
        }
    }
    out
}

/// Where raum's lines start in a developer's own instruction file.
pub const RAUM_BLOCK_START: &str = "<!-- raum: conventions -->";
/// Where they end.
pub const RAUM_BLOCK_END: &str = "<!-- /raum -->";

/// A developer's own file whose raum block cannot be told apart: a marker
/// without its pair, two blocks, or the end before the start. Nothing is
/// written to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MalformedBlock;

/// The lines of raum's block in `lines`: the start marker's line and the
/// end marker's. `Ok(None)` without a block.
fn raum_block(lines: &[&str]) -> Result<Option<(usize, usize)>, MalformedBlock> {
    let starts: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i].trim() == RAUM_BLOCK_START)
        .collect();
    let ends: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i].trim() == RAUM_BLOCK_END)
        .collect();
    match (starts.as_slice(), ends.as_slice()) {
        ([], []) => Ok(None),
        ([start], [end]) if start < end => Ok(Some((*start, *end))),
        _ => Err(MalformedBlock),
    }
}

/// `existing` (a developer's own instruction file; empty when it does not
/// exist) with `- {line}` as the last line of raum's block, the block
/// added at the end when there is none. Everything else stays as it was.
/// `Ok(None)` when the file already says it anywhere, or the line is
/// empty.
pub fn insert_in_raum_block(existing: &str, line: &str) -> Result<Option<String>, MalformedBlock> {
    let line = one_line(line);
    let lines: Vec<&str> = existing.lines().collect();
    let block = raum_block(&lines)?;
    if line.is_empty() || already_written(existing, &line) {
        return Ok(None);
    }
    let item = format!("- {line}");
    let mut text = if let Some((_, end)) = block {
        let mut out: Vec<String> = lines[..end].iter().map(|l| (*l).to_string()).collect();
        out.push(item);
        out.extend(lines[end..].iter().map(|l| (*l).to_string()));
        out.join("\n")
    } else {
        let mut text = existing.trim_end_matches('\n').to_string();
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(RAUM_BLOCK_START);
        text.push('\n');
        text.push_str(&item);
        text.push('\n');
        text.push_str(RAUM_BLOCK_END);
        text
    };
    text.push('\n');
    Ok(Some(text))
}

/// `existing` without the item `- {line}` in raum's block; the block goes
/// too once it holds nothing, with the blank line [`insert_in_raum_block`]
/// put before it. `None` when the block does not hold that exact item (it
/// was edited by hand: left as it is).
#[must_use]
pub fn remove_from_raum_block(existing: &str, line: &str) -> Option<String> {
    let item = format!("- {}", one_line(line));
    let lines: Vec<&str> = existing.lines().collect();
    let (start, end) = raum_block(&lines).ok()??;
    let at = (start + 1..end).find(|&i| lines[i].trim_end() == item)?;
    let mut out: Vec<&str> = lines.clone();
    out.remove(at);
    let end = end - 1;
    if (start + 1..end).all(|i| out[i].trim().is_empty()) {
        out.drain(start..=end);
        if start > 0 && start == out.len() && out[start - 1].trim().is_empty() {
            out.remove(start - 1);
        }
    }
    if out.is_empty() {
        return Some(String::new());
    }
    let mut text = out.join("\n");
    if existing.ends_with('\n') {
        text.push('\n');
    }
    Some(text)
}

/// The developer's own instruction file of every harness in `in_use`,
/// once each, under `home`.
#[must_use]
pub fn user_files(home: &Path, in_use: &[&dyn HeadlessHarness]) -> Vec<std::path::PathBuf> {
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    for h in in_use {
        if let Some(path) = h.user_instruction_file(home)
            && !out.contains(&path)
        {
            out.push(path);
        }
    }
    out
}

fn is_list_item(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("- ")
        || t.starts_with("* ")
        || t.starts_with("+ ")
        || t.split_once(". ")
            .is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests;
