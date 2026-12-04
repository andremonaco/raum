//! What the fix duties read: the default branch and its runs, the newest
//! deployment per environment, and a merged pull request's merge commit.
//! The reads come with the fix duty (P4.4); until then nothing is read.

use std::path::Path;

use raum_core::doppel::duty::engine::{Reads, Seen};

/// Read what the fix duties stepped this beat asked for into `seen`.
pub(super) fn gather(_root: &Path, _reads: &Reads, _seen: &mut Seen) {}
