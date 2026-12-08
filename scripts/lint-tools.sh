#!/bin/bash
# Pinned shellcheck and actionlint for `task lint:sh` / `task lint:actions`
# and their prek hooks, without installing anything globally.
#
#   bash scripts/lint-tools.sh install                 fetch both (no-op when current)
#   bash scripts/lint-tools.sh run <tool> [args...]    fetch <tool> if needed, then run it
#
# Versions and archive checksums are pinned in scripts/lint-tools.env. Each
# archive must match its sha256 before it is unpacked; the tools live in
# scripts/.build/lint-tools/<tool>-<version>/ (git-ignored). Nothing outside
# that directory changes.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lint-tools.env
. "$here/lint-tools.env"

root="${RAUM_LINT_TOOLS_DIR:-$here/.build/lint-tools}"

fail() {
  echo "lint-tools: $*" >&2
  exit 1
}

# Release asset name, pinned sha256 and the binary's path inside the archive,
# for this machine.
asset() {
  local tool="$1" os arch
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$tool:$os:$arch" in
    shellcheck:Darwin:arm64)
      name="shellcheck-v$SHELLCHECK_VERSION.darwin.aarch64.tar.xz" sum="$SHELLCHECK_SHA256_DARWIN_AARCH64" ;;
    shellcheck:Darwin:x86_64)
      name="shellcheck-v$SHELLCHECK_VERSION.darwin.x86_64.tar.xz" sum="$SHELLCHECK_SHA256_DARWIN_X86_64" ;;
    shellcheck:Linux:x86_64)
      name="shellcheck-v$SHELLCHECK_VERSION.linux.x86_64.tar.xz" sum="$SHELLCHECK_SHA256_LINUX_X86_64" ;;
    actionlint:Darwin:arm64)
      name="actionlint_${ACTIONLINT_VERSION}_darwin_arm64.tar.gz" sum="$ACTIONLINT_SHA256_DARWIN_ARM64" ;;
    actionlint:Darwin:x86_64)
      name="actionlint_${ACTIONLINT_VERSION}_darwin_amd64.tar.gz" sum="$ACTIONLINT_SHA256_DARWIN_AMD64" ;;
    actionlint:Linux:x86_64)
      name="actionlint_${ACTIONLINT_VERSION}_linux_amd64.tar.gz" sum="$ACTIONLINT_SHA256_LINUX_AMD64" ;;
    *) fail "no $tool is pinned for $os $arch (scripts/lint-tools.env)" ;;
  esac
  case "$tool" in
    shellcheck)
      version="$SHELLCHECK_VERSION"
      url="https://github.com/koalaman/shellcheck/releases/download/v$version/$name"
      inner="shellcheck-v$version/shellcheck" ;;
    actionlint)
      version="$ACTIONLINT_VERSION"
      url="https://github.com/rhysd/actionlint/releases/download/v$version/$name"
      inner="actionlint" ;;
  esac
  dest="$root/$tool-$version"
}

# Print the path of <tool>, fetching and verifying it first when missing.
ensure() {
  local tool="$1" name sum version url inner dest tmp got
  asset "$tool"
  if [ -x "$dest/$tool" ]; then
    echo "$dest/$tool"
    return
  fi
  mkdir -p "$root"
  tmp="$(mktemp -d "$root/.download.XXXXXX")"
  # shellcheck disable=SC2064 # expand $tmp now: it is local to this call
  trap "rm -rf '$tmp'" EXIT
  curl --proto '=https' --tlsv1.2 -fsSL --connect-timeout 10 --max-time 300 \
    -o "$tmp/$name" "$url" || fail "could not download $url"
  got="$(shasum -a 256 "$tmp/$name" | cut -d' ' -f1)"
  [ "$got" = "$sum" ] || fail "$name has sha256 $got; scripts/lint-tools.env pins $sum"
  mkdir -p "$tmp/x"
  tar -xf "$tmp/$name" -C "$tmp/x"
  [ -f "$tmp/x/$inner" ] || fail "$name has no $inner"
  chmod 755 "$tmp/x/$inner"
  # One rename on the same file system: a second run fetching at the same
  # time (prek runs hooks in parallel) replaces it with the same bytes.
  mkdir -p "$dest"
  mv -f "$tmp/x/$inner" "$dest/$tool"
  rm -rf "$tmp"
  trap - EXIT
  echo "lint-tools: $tool $version installed in $dest (sha256 $sum verified)" >&2
  echo "$dest/$tool"
}

case "${1:-}" in
  install)
    ensure shellcheck > /dev/null
    ensure actionlint > /dev/null
    ;;
  run)
    [ $# -ge 2 ] || fail "usage: lint-tools.sh run <shellcheck|actionlint> [args...]"
    tool="$2"
    shift 2
    case "$tool" in
      shellcheck | actionlint) ;;
      *) fail "unknown tool: $tool (shellcheck or actionlint)" ;;
    esac
    bin="$(ensure "$tool")"
    # actionlint runs shellcheck on every `run:` block when it finds one.
    if [ "$tool" = actionlint ]; then
      exec "$bin" -shellcheck "$(ensure shellcheck)" "$@"
    fi
    exec "$bin" "$@"
    ;;
  *) fail "usage: lint-tools.sh install | run <shellcheck|actionlint> [args...]" ;;
esac
