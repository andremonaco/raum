//! What the verify duties read from CI and git: a branch's workflow runs,
//! whether one commit includes another, a worktree's revision, and the
//! workflow files at a commit. Only `git` and `gh`. The reads come with the
//! first duty that asks for them (P4.3); until then nothing is read.

use std::path::Path;

use raum_core::doppel::duty::engine::{Reads, Seen};

/// Read what the duties stepped this beat asked for into `seen`.
pub(super) fn gather(_root: &Path, _reads: &Reads, _seen: &mut Seen) {}

/// Whether each `(base, head)` head includes its base, into
/// `seen.contains`.
pub(super) fn gather_pairs(_root: &Path, _pairs: &[(String, String)], _seen: &mut Seen) {}
