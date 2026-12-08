#!/bin/bash
# Builds Ghostty from source for native/RaumTerm (`task native:ghostty`):
# GhosttyKit.xcframework for macOS (arm64 + x86_64), wrapped in the local
# `libghostty-spm` package that native/RaumTerm/Package.swift depends on by
# path. No prebuilt Ghostty is downloaded anywhere.
#
#   bash native/ghostty/build.sh              build, or do nothing when current
#   bash native/ghostty/build.sh --up-to-date exit 0 when current, 1 otherwise
#   bash native/ghostty/build.sh --key        print the build key (CI's cache key)
#
# Inputs, all pinned in pins.env: Ghostty and libghostty-spm by commit and by
# a sha256 over their files (checked before anything runs), and Zig by
# version (checked here; `task native:zig` installs it). Also needed: Xcode
# 26+ with its Metal Toolchain component, git, python3. The build steps are
# libghostty-spm's own scripts at the pinned commit, the ones its CI used for
# the prebuilt binary this replaces:
#   Script/build-platform.sh <ghostty> macos   applies Patches/ghostty, runs
#     `zig build -Doptimize=ReleaseFast -Dapp-runtime=none -Demit-exe=false
#     -Demit-xcframework=false -Demit-macos-app=false -Demit-docs=false
#     -Dsentry=false -Dcustom-shaders=false -Dinspector=false -Di18n=false
#     -Dtarget=<arch>-macos` for aarch64 and x86_64 (Script/build-ghostty.sh)
#     and joins the two archives with lipo;
#   Script/merge-xcframework.sh   adds ghostty.h and its module map
#     (xcodebuild -create-xcframework) and checks the result.
#
# Output: native/ghostty/.build/libghostty-spm (GHOSTTY_PACKAGE_DIR) — the
# package's files at the pinned commit, Package.local.swift as its manifest,
# the xcframework in BinaryTarget/, and THIRD-PARTY-NOTICES(.json) for what
# the library contains (notices.py). It records a build key (pins.env, this
# script, the libintl patch, notices.py/.json, licenses/, the frame-data checker,
# and the selected Xcode's version and build) and the sha256 of what it built. While both
# match, nothing is rebuilt.
# Sources, the Zig caches and the log live in native/ghostty/.build/work
# (GHOSTTY_WORK_DIR). Both are gitignored.
set -euo pipefail
export PYTHONDONTWRITEBYTECODE=1

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=pins.env
. "$here/pins.env"

work="${GHOSTTY_WORK_DIR:-$here/.build/work}"
pkg="${GHOSTTY_PACKAGE_DIR:-$here/.build/libghostty-spm}"
zig_root="${GHOSTTY_ZIG_DIR:-$here/.build/zig}"

fail() {
  echo "native:ghostty: $*" >&2
  exit 1
}

# One build at a time per work directory (`task dev` and `task native:test`
# may start together); the second waits and then finds the build current.
mkdir -p "$work"
if [ -z "${RAUM_GHOSTTY_LOCKED:-}" ]; then
  RAUM_GHOSTTY_LOCKED=1 exec /usr/bin/lockf -k "$work/.lock" /bin/bash "$here/build.sh" "$@"
fi

# The selected Xcode, read from its version.plist (`xcodebuild -version`
# takes seconds, and this runs before every native task). Command line
# tools alone have no version.plist and cannot build Ghostty.
developer="$(xcode-select -p 2>/dev/null || true)"
[ -f "$developer/../version.plist" ] \
  || fail "Xcode is needed (xcodebuild, libtool, lipo, the Metal compiler and the macOS SDK). Install Xcode 26 or newer and select it: sudo xcode-select -s /Applications/Xcode.app"
xcode="Xcode $(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$developer/../version.plist") ($(/usr/libexec/PlistBuddy -c 'Print :ProductBuildVersion' "$developer/../version.plist"))"
key="$({ cat "$here/pins.env" "$here/build.sh" "$here/optional-libintl.patch" \
  "$here/notices.py" "$here/notices.json" "$here/check-framedata.py" "$here"/licenses/*
  echo "$xcode"; } | shasum -a 256 | cut -d' ' -f1)"
# What a finished build recorded about its own output. Checked on every run,
# so a truncated or partly replaced package (an interrupted copy, a damaged
# cache restore) is rebuilt. It cannot vouch for a package someone rewrote
# together with this file: CI restores only under the exact build key, and
# the release never restores at all.
outputs=(BinaryTarget/GhosttyKit.xcframework/macos-arm64_x86_64/libghostty.a
  BinaryTarget/GhosttyKit.xcframework/Info.plist THIRD-PARTY-NOTICES.json THIRD-PARTY-NOTICES)
current() {
  [ -f "$pkg/.raum-build-key" ] && [ "$(cat "$pkg/.raum-build-key")" = "$key" ] \
    && [ -f "$pkg/.raum-build-sha256" ] \
    && (cd "$pkg" && shasum -a 256 -s -c .raum-build-sha256)
}

case "${1:-}" in
  --up-to-date) current && exit 0 || exit 1 ;;
  --key) echo "$key"; exit 0 ;;
  "") ;;
  *) fail "unknown argument: $1 (only --up-to-date or --key)" ;;
esac

if current; then
  echo "native:ghostty: Ghostty $GHOSTTY_VERSION from source is current in $pkg"
  exit 0
fi

# Zig: $ZIG, else the one `task native:zig` installed, else PATH. It must be
# exactly the pinned version (Ghostty's build.zig refuses another minor, and
# the patch stack and the build were verified with this one). In CI only the
# checksum-verified install of `task native:zig` is accepted.
zig="${ZIG:-}"
if [ -n "$zig" ] && [ -n "${CI:-}" ]; then
  fail "\$ZIG is set ($zig); in CI only the Zig that task native:zig installed and checked is used"
fi
if [ -z "$zig" ]; then
  if [ -x "$zig_root/$ZIG_VERSION/zig" ]; then
    zig="$zig_root/$ZIG_VERSION/zig"
  elif [ -z "${CI:-}" ] && command -v zig >/dev/null 2>&1; then
    zig="$(command -v zig)"
  fi
fi
looked=", PATH"
[ -z "${CI:-}" ] || looked="; PATH is not used in CI"
[ -n "$zig" ] \
  || fail "Ghostty $GHOSTTY_VERSION builds with Zig $ZIG_VERSION, which was not found (\$ZIG, $zig_root/$ZIG_VERSION/zig$looked). Install it with: task native:zig"
zig_version="$("$zig" version 2>/dev/null || true)"
[ "$zig_version" = "$ZIG_VERSION" ] \
  || fail "$zig is Zig ${zig_version:-of unknown version}; Ghostty $GHOSTTY_VERSION needs exactly $ZIG_VERSION. Install it with: task native:zig (used before the one on PATH)"

command -v git >/dev/null 2>&1 \
  || fail "git is needed (it fetches the sources and applies the patches). Install it with: xcode-select --install"
command -v python3 >/dev/null 2>&1 \
  || fail "python3 is needed (libghostty-spm's xcframework check and check-framedata.py). Install it with: xcode-select --install"
# Ghostty compiles its Metal shaders into the library (`xcrun -sdk macosx
# metal`); since Xcode 26 that compiler is a separate Xcode component.
metal="$(xcrun -sdk macosx metal --version 2>/dev/null | head -n 1 || true)"
[ -n "$metal" ] \
  || fail "Ghostty's shaders need Xcode's Metal Toolchain, which is not installed. Install it with: xcodebuild -downloadComponent MetalToolchain (or Xcode > Settings > Components)"

# A cold build peaks at about 1.5 GB under $work (sources, fetched
# dependencies, per-target caches); refuse to start with less than 3 GB.
free_kb="$(df -Pk "$work" | awk 'NR == 2 { print $4 }')"
[ "$free_kb" -ge $((3 * 1024 * 1024)) ] \
  || fail "only $((free_kb / 1024)) MB free under $work; a Ghostty build needs up to 1.5 GB while it runs, and this check wants 3 GB"

started=$SECONDS
src="$work/src"
log="$work/build.log"
rm -f "$log"
echo "native:ghostty: building Ghostty $GHOSTTY_VERSION from source (Zig $ZIG_VERSION, $xcode); log: $log"

# Each source: a fresh shallow fetch of exactly the pinned commit, then the
# sha256 over its files. Fresh, because the patches are applied in place.
# With a tag, that tag is fetched too and must point at the commit: Ghostty
# takes its version from `git describe --exact-match --tags`, and without
# the tag it would call itself a dev build (1.3.1-HEAD+<hash>) instead of
# 1.3.1, unlike the prebuilt binary.
fetch_pinned() {
  local name="$1" url="$2" commit="$3" want="$4" tag="${5:-}" dir="$src/$1" got
  local refs=("$commit")
  [ -z "$tag" ] || refs+=("refs/tags/$tag:refs/tags/$tag")
  rm -rf "$dir"
  mkdir -p "$dir"
  git -C "$dir" init -q >> "$log" 2>&1
  git -C "$dir" fetch -q --depth 1 --no-tags "$url" "${refs[@]}" >> "$log" 2>&1 \
    || fail "$name: could not fetch ${refs[*]} from $url (see $log)"
  if [ -n "$tag" ]; then
    got="$(git -C "$dir" rev-parse "refs/tags/$tag^{commit}")" \
      || fail "$name: the fetch brought no tag $tag"
    [ "$got" = "$commit" ] || fail "$name: tag $tag is $got upstream, not the pinned $commit"
  fi
  git -C "$dir" -c core.autocrlf=false -c advice.detachedHead=false checkout -q --detach "$commit" \
    || fail "$name: could not check out $commit"
  got="$(git -C "$dir" rev-parse HEAD)" || fail "$name: no HEAD after the checkout"
  [ "$got" = "$commit" ] || fail "$name: fetched $got, not the pinned $commit"
  got="$(cd "$dir" && git ls-files -z | xargs -0 shasum -a 256 | shasum -a 256 | cut -d' ' -f1)" \
    || fail "$name: could not hash the files of $commit"
  [ "$got" = "$want" ] || fail "$name: the files at $commit have sha256 $got; pins.env expects $want"
  echo "native:ghostty: $name $commit, files sha256 verified"
}
fetch_pinned libghostty-spm "$LIBGHOSTTY_SPM_REPO" "$LIBGHOSTTY_SPM_COMMIT" "$LIBGHOSTTY_SPM_TREE_SHA256"
fetch_pinned ghostty "$GHOSTTY_REPO" "$GHOSTTY_COMMIT" "$GHOSTTY_TREE_SHA256" "v$GHOSTTY_VERSION"
spm="$src/libghostty-spm"
[ "$(tr -d '[:space:]' < "$spm/Ghostty.ref")" = "$GHOSTTY_COMMIT" ] \
  || fail "libghostty-spm $LIBGHOSTTY_SPM_VERSION targets Ghostty $(cat "$spm/Ghostty.ref"), not GHOSTTY_COMMIT; move both pins together"
[ "$(tr -d '[:space:]' < "$spm/Ghostty.version")" = "$GHOSTTY_VERSION" ] \
  || fail "libghostty-spm $LIBGHOSTTY_SPM_VERSION targets Ghostty $(cat "$spm/Ghostty.version"), not $GHOSTTY_VERSION"

# The patch stack, applied once here so its one binary file can be checked
# before anything is built (build-ghostty.sh applies it again per
# architecture; every patch skips itself when already applied).
"$spm/Script/apply-patches.sh" "$src/ghostty" >> "$log" 2>&1 \
  || { tail -n 20 "$log" >&2; fail "libghostty-spm's patches do not apply to Ghostty $GHOSTTY_COMMIT (see $log)"; }
python3 -I -B "$here/check-framedata.py" "$src/ghostty/src/build/framegen" >> "$log" \
  || fail "patch 0003's framedata.compressed is not built from Ghostty's frames (see $log)"
# Ghostty 1.3.1 still bundles libintl on Darwin with i18n disabled.
git -C "$src/ghostty" apply "$here/optional-libintl.patch" >> "$log" 2>&1 \
  || fail "the optional-libintl patch does not apply to Ghostty $GHOSTTY_COMMIT (see $log)"

zig_bin="$(dirname "$zig")"
export PATH="$zig_bin:$PATH"
unset ZIG_LIB_DIR ZIG_LOCAL_CACHE_DIR
# Zig's global cache starts empty every build: Zig hashes a dependency only
# when it fetches it and trusts a p/<hash> directory that already exists, so
# a reused cache could build edited sources. Fetching again costs about
# 320 MB and seconds; the cache is left behind afterwards for inspection.
export ZIG_GLOBAL_CACHE_DIR="$work/zig-global-cache"
export BUILD_CACHE_ROOT="$work/cache"
rm -rf "$ZIG_GLOBAL_CACHE_DIR" "$work/cache" "$work/artifacts" "$work/xcframework"

# Zig 0.15.2 cannot link its build runner against a macOS SDK whose
# libSystem.tbd names no arm64-macos target (Xcode 27). libghostty-spm's
# overlay then points this process at a patched copy of the SDK's usr/lib;
# with any other SDK it prints nothing and changes nothing.
overlay="$("$spm/Script/support/xcode27-sdk-overlay.sh" 2>> "$log")" \
  || fail "libghostty-spm's SDK overlay failed (see $log)"
eval "$overlay"

echo "native:ghostty: zig build for aarch64-macos and x86_64-macos (several minutes)"
# `--verbose` (passed on by build-ghostty.sh) logs every compile command;
# notices.py reads them below to know what the library is made of. raum
# ships no Ghostty translations, so disable Ghostty's gettext calls.
export ZIG_BUILD_EXTRA_ARGS='--verbose -Di18n=false'
# Bounded: Zig fetches Ghostty's dependencies itself and has no timeout of
# its own, so a stalled download would otherwise hang until the CI job's
# limit with nothing to show (a release dry run sat here for 42 minutes; the
# build takes about 8). The build runs in its own process group, which is
# ended as a whole when the time is up. GHOSTTY_BUILD_TIMEOUT: seconds.
build_timeout="${GHOSTTY_BUILD_TIMEOUT:-1800}"
case "$build_timeout" in
  '' | *[!0-9]*) fail "GHOSTTY_BUILD_TIMEOUT must be a number of seconds, not '$build_timeout'" ;;
esac
status=0
python3 -I -B - "$build_timeout" \
  "$spm/Script/build-platform.sh" "$src/ghostty" macos "$work/artifacts" >> "$log" 2>&1 <<'PY' || status=$?
import os, signal, subprocess, sys

limit, command = int(sys.argv[1]), sys.argv[2:]
build = subprocess.Popen(command, start_new_session=True)
try:
    sys.exit(build.wait(timeout=limit))
except subprocess.TimeoutExpired:
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.killpg(build.pid, sig)
        except ProcessLookupError:
            break
        try:
            build.wait(timeout=10)
            break
        except subprocess.TimeoutExpired:
            pass
    sys.exit(124)
PY
if [ "$status" -eq 124 ]; then
  tail -n 40 "$log" >&2
  fail "the Zig build was stopped after $((build_timeout / 60)) minutes without finishing, most likely a stalled dependency download; run it again (full log: $log; GHOSTTY_BUILD_TIMEOUT=<seconds> changes the limit)"
fi
[ "$status" -eq 0 ] \
  || { tail -n 40 "$log" >&2; fail "the Zig build failed (full log: $log)"; }
"$spm/Script/merge-xcframework.sh" "$work/artifacts" "$work/xcframework/GhosttyKit.xcframework" >> "$log" 2>&1 \
  || { tail -n 20 "$log" >&2; fail "assembling GhosttyKit.xcframework failed (full log: $log)"; }

# The package: libghostty-spm's files at the pinned commit (its Swift layer
# and resources), its local manifest, and the xcframework built above.
stage="$pkg.new"
rm -rf "$stage"
mkdir -p "$stage/BinaryTarget"
git -C "$spm" archive --format=tar HEAD | tar -x -C "$stage"
cp "$stage/Package.local.swift" "$stage/Package.swift"
mv "$work/xcframework/GhosttyKit.xcframework" "$stage/BinaryTarget/"
lib="$stage/BinaryTarget/GhosttyKit.xcframework/macos-arm64_x86_64/libghostty.a"
[ -f "$lib" ] || fail "the xcframework has no macos-arm64_x86_64 library"
# Third-party notices from the pinned sources' licence files, for exactly
# what this library compiles and embeds (notices.py; notices.json claims
# every component). `native:stage` completes them for raum.app.
# notices.py reads all of $log before it prints anything that is appended to it.
# shellcheck disable=SC2094
python3 -I -B "$here/notices.py" ghostty --manifest "$here/notices.json" --licenses "$here/licenses" \
  --pins "$here/pins.env" --log "$log" --archive "$lib" --ghostty "$src/ghostty" --spm "$spm" \
  --packages "$ZIG_GLOBAL_CACHE_DIR/p" --ignore "$work/cache" \
  --out-json "$stage/THIRD-PARTY-NOTICES.json" --out-text "$stage/THIRD-PARTY-NOTICES" >> "$log" 2>&1 \
  || { grep '^notices:' "$log" >&2; fail "third-party notices are incomplete (native/ghostty/notices.json; full log: $log)"; }
cat > "$stage/.raum-build-info" <<EOF
Built from source by native/ghostty/build.sh on $(date -u +%Y-%m-%dT%H:%M:%SZ)
Ghostty $GHOSTTY_VERSION $GHOSTTY_COMMIT
libghostty-spm $LIBGHOSTTY_SPM_VERSION $LIBGHOSTTY_SPM_COMMIT
Zig $ZIG_VERSION, $zig, sha256 $(shasum -a 256 "$zig" | cut -d' ' -f1)
$xcode
$metal
libghostty.a sha256 $(shasum -a 256 "$lib" | cut -d' ' -f1), $(lipo -archs "$lib")
EOF
(cd "$stage" && shasum -a 256 "${outputs[@]}") > "$stage/.raum-build-sha256" \
  || fail "could not hash the built package"
echo "$key" > "$stage/.raum-build-key"
# Swap the new package in with two renames, so a Swift build reading the old
# one sees either a whole old or a whole new package, not a removal in
# progress.
rm -rf "$pkg.old"
[ ! -e "$pkg" ] || mv "$pkg" "$pkg.old"
mv "$stage" "$pkg"
rm -rf "$pkg.old"

# The per-target Zig caches are several GB and useless to the next build.
rm -rf "$work/cache" "$work/artifacts" "$work/xcframework"
echo "native:ghostty: done in $(((SECONDS - started) / 60)) min $(((SECONDS - started) % 60)) s: $pkg"
