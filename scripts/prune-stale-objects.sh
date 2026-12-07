#!/usr/bin/env bash
# Deletes the object files rustc leaves behind in target/**/debug/deps.
#
# On macOS the dev and test profiles default to split-debuginfo=unpacked: a
# linked binary carries no debug info of its own, only a debug map naming the
# .rcgu.o files it was linked from. Every incremental rebuild of a workspace
# crate writes a fresh set of those under new names and nothing ever removes
# the old set, so deps/ grows by gigabytes a day while agents rebuild tests
# (45 GB in one worktree's target/test within a day and a half).
#
# This keeps every object a binary in deps/ still names in its debug map and
# deletes the rest. Cargo never reads them (they are not declared outputs), so
# nothing rebuilds. Objects linked or written in the last MIN_AGE_MINUTES
# (default 60) are kept too: a build running right now may not have linked
# them yet. The age is the inode's change time, which a hard link refreshes.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd -P)"
min_age="${MIN_AGE_MINUTES:-60}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

shopt -s nullglob
for deps in "$root"/target/debug/deps "$root"/target/*/debug/deps; do
  # nullglob drops only the glob; the literal target/debug/deps is listed
  # even before `task dev` ever built it (a fresh clone or worktree).
  [ -d "$deps" ] || continue
  # Executables and dylibs: the only files whose debug maps name objects.
  find "$deps" -maxdepth 1 -type f ! -name '*.o' \( -perm -u+x -o -name '*.dylib' \) \
    -print0 >"$work/bins"
  : >"$work/keep"
  while IFS= read -r -d '' bin; do
    # A binary nm cannot read (one being linked right now) names nothing we
    # could keep for it; the age guard covers its fresh objects.
    nm -ap "$bin" 2>/dev/null | awk '$5 == "OSO" { sub(/^.* OSO /, ""); print }' \
      >>"$work/keep" || true
  done <"$work/bins"

  find "$deps" -maxdepth 1 -type f -name '*.o' -cmin +"$min_age" |
    awk -v keep="$work/keep" '
      BEGIN { while ((getline line < keep) > 0) { n = split(line, p, "/"); kept[p[n]] = 1 } }
      { n = split($0, p, "/"); if (!(p[n] in kept)) print }
    ' >"$work/stale"

  count="$(wc -l <"$work/stale" | tr -d ' ')"
  if [ "$count" -gt 0 ]; then
    tr '\n' '\0' <"$work/stale" | xargs -0 rm -f
    echo "Removed $count stale object files from ${deps#"$root"/}"
  fi
done
