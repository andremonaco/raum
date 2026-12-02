#!/bin/bash
# Installs the Zig that builds Ghostty (`task native:zig`): ZIG_VERSION from
# pins.env, for this Mac's architecture, into
# native/ghostty/.build/zig/<version> (or $GHOSTTY_ZIG_DIR/<version>). Nothing
# outside that directory changes.
#
# The tarball must match the sha256 pinned in pins.env before it is unpacked,
# so it does not matter where it comes from. As the Zig project asks of
# automated downloads (ziglang.org/download/community-mirrors), it tries up to
# five community mirrors in random order first and ziglang.org last.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=pins.env
. "$here/pins.env"

root="${GHOSTTY_ZIG_DIR:-$here/.build/zig}"
dest="$root/$ZIG_VERSION"

# One install at a time; a second run waits and then finds Zig installed.
mkdir -p "$root"
if [ -z "${RAUM_ZIG_LOCKED:-}" ]; then
  RAUM_ZIG_LOCKED=1 exec /usr/bin/lockf -k "$root/.lock" /bin/bash "$here/zig.sh" "$@"
fi

case "$(uname -m)" in
  arm64) arch=aarch64 sum="$ZIG_SHA256_AARCH64_MACOS" ;;
  x86_64) arch=x86_64 sum="$ZIG_SHA256_X86_64_MACOS" ;;
  *) echo "native:zig: no Zig is pinned for $(uname -m)" >&2; exit 1 ;;
esac

if [ -x "$dest/zig" ] && [ "$("$dest/zig" version 2>/dev/null)" = "$ZIG_VERSION" ]; then
  echo "native:zig: Zig $ZIG_VERSION is installed in $dest"
  exit 0
fi

name="zig-$arch-macos-$ZIG_VERSION"
mkdir -p "$root"
tmp="$(mktemp -d "$root/.download.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

get() {
  curl --proto '=https' --tlsv1.2 -fsSL --connect-timeout 10 --max-time "$2" -o "$3" "$1"
}

sources=()
if get https://ziglang.org/download/community-mirrors.txt 20 "$tmp/mirrors.txt"; then
  while IFS= read -r mirror; do
    case "$mirror" in https://*) sources+=("${mirror%/}/$name.tar.xz") ;; esac
  done < <(awk 'BEGIN { srand() } NF { print rand() "\t" $0 }' "$tmp/mirrors.txt" | sort | cut -f2- | head -n 5)
fi
sources+=("https://ziglang.org/download/$ZIG_VERSION/$name.tar.xz")

tarball="$tmp/$name.tar.xz"
found=
for url in "${sources[@]}"; do
  if get "$url" 300 "$tarball" && [ "$(shasum -a 256 "$tarball" | cut -d' ' -f1)" = "$sum" ]; then
    found="$url"
    break
  fi
  echo "native:zig: $url failed or does not match the pinned sha256; trying the next source" >&2
  rm -f "$tarball"
done
if [ -z "$found" ]; then
  echo "native:zig: could not download $name.tar.xz with sha256 $sum" >&2
  exit 1
fi
echo "native:zig: $name.tar.xz from $found, sha256 $sum verified"

tar -xJf "$tarball" -C "$tmp"
rm -rf "$dest"
mv "$tmp/$name" "$dest"
version="$("$dest/zig" version)"
if [ "$version" != "$ZIG_VERSION" ]; then
  echo "native:zig: $dest/zig reports $version, not $ZIG_VERSION" >&2
  exit 1
fi
echo "native:zig: Zig $ZIG_VERSION installed in $dest"
