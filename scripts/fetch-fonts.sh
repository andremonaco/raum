#!/usr/bin/env sh
# Downloads JetBrains Mono WOFF2 fonts into frontend/public/fonts/.
# Existing files are reused only if they match the pinned upstream bytes.
set -eu
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
FRONTEND="$SCRIPT_DIR/../frontend"
DEST="$FRONTEND/public/fonts"
mkdir -p "$DEST" "$FRONTEND/.vite"
COMMIT="$(cat "$SCRIPT_DIR/licenses/JetBrainsMono.rev")"
BASE="https://raw.githubusercontent.com/JetBrains/JetBrainsMono/$COMMIT/fonts/webfonts"

verify() {
  printf '%s  %s\n' "$1" "$2" | shasum -a 256 -c -s
}

fetch() {
  file="$1"
  digest="$2"
  if [ -f "$DEST/$file" ] && verify "$digest" "$DEST/$file" 2>/dev/null; then
    return
  fi
  echo "fetching $file ($COMMIT)"
  curl --proto '=https' -fsSL -o "$temp/$file" "$BASE/$file"
  if ! verify "$digest" "$temp/$file"; then
    echo "checksum mismatch for $file at $COMMIT" >&2
    exit 1
  fi
  mv -f "$temp/$file" "$DEST/$file"
}

temp="$(mktemp -d "$FRONTEND/.vite/jetbrains-mono.XXXXXX")"
trap 'rm -rf "$temp"' 0
fetch JetBrainsMono-Regular.woff2 f1a7a03672cdd494ce0d5543fac6e4360fe22403c6de297fdc2e55a815f7baff
fetch JetBrainsMono-Bold.woff2 08863c7964612257a90bd821e3127dc5ccb0b5046f881673a1ade5809eb21d0f
fetch JetBrainsMono-Italic.woff2 9f158b85eca345daeee01dfffa602709a905ea08b0cc60dbf6153cbbd97da08f
