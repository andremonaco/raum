#!/usr/bin/env bash
# Rebuild the app icon from its sources.
#
#   scripts/icon/build.sh            # full quality (a few minutes)
#   SAMPLES=96 scripts/icon/build.sh # quick preview
#
# The mark is a path-traced render (Blender/Cycles) of the RaumLogo glyph:
# centred on the tile at 44% of its width, the proportions of RaumLogo in a
# 64px tile at size 36 (the dock preview in Settings). It is rendered twice,
# once placed for the flat icon and once for the Liquid Glass layer, then
# every platform size is derived from those.
# The in-app logo (frontend RaumLogo) is the same render without a tile, in
# black lacquer for light themes and white for dark ones.
#
# Needs: blender, rsvg-convert, magick, cargo-tauri, Xcode (actool).
# `uv run scripts/icon/outline.py > scripts/icon/outline.json` regenerates the
# glyph outline; it only changes when the glyph itself does.
set -euo pipefail
cd "$(dirname "$0")/../.."

SAMPLES="${SAMPLES:-768}"
ICONS=src-tauri/icons
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

render() { # <out.png> <offset> <scale> [render.py args]: 2048px render of the 1024 canvas
  local out="$1" offset="$2" scale="$3"
  shift 3
  blender -b -P scripts/icon/render.py -- \
    --out "$TMP/$out" --offset "$offset" --scale "$scale" --samples "$SAMPLES" "$@" \
    >"$TMP/$out.log" 2>&1 || { tail -30 "$TMP/$out.log" >&2; exit 1; }
}

# The 100-unit glyph box on the 1024 canvas. Flat icon: the tile is the 824px
# squircle at (100, 100). Glass layer: macOS supplies the tile, so the whole
# canvas is the tile.
render flat.png 329.4 3.652 &
render glass.png 285.1 4.538 &
# In-app logo: the canvas is 140 glyph units, RaumLogo's 100-unit viewBox plus a
# 20-unit margin for the lean and the shadow. The top face fills the viewBox
# the way the flat logo did (box scaled 0.788 around its centre).
render mark-ink.png 223.8 5.764 --finish ink &
render mark-pearl.png 223.8 5.764 --finish pearl &
wait
for f in flat glass; do magick "$TMP/$f.png" -filter Lanczos -resize 1024x1024 "$TMP/$f.png"; done
for f in ink pearl; do
  magick "$TMP/mark-$f.png" -filter Lanczos -resize 256x256 -strip "frontend/src/assets/raum-mark-$f.png"
done

rsvg-convert -w 1024 -h 1024 scripts/icon-source.svg -o "$TMP/tile.png"
magick "$TMP/tile.png" "$TMP/flat.png" -composite -strip scripts/icon-source.png
magick "$TMP/glass.png" -strip "$ICONS/AppIcon.icon/Assets/mark.png"

# README logo (dark scheme): just the tile.
magick scripts/icon-source.png -crop 824x824+100+100 +repage -filter Lanczos -resize 320x320 \
  -strip assets/logo-dark.png

cargo tauri icon scripts/icon-source.png -o "$ICONS"
# raum ships for macOS only: drop the Android, iOS, Windows (.ico, Store
# logos) and unused PNG sizes `cargo tauri icon` always generates. Keep
# 32x32.png, 128x128.png, 128x128@2x.png, icon.png and icon.icns.
rm -rf "$ICONS/android" "$ICONS/ios" "$ICONS"/Square*Logo.png "$ICONS/StoreLogo.png" \
  "$ICONS/64x64.png" "$ICONS/icon.ico"
xcrun actool "$ICONS/AppIcon.icon" --compile "$ICONS/icon-compiled" \
  --app-icon AppIcon --include-all-app-icons --enable-on-demand-resources NO \
  --development-region en --target-device mac --platform macosx \
  --minimum-deployment-target 11.0 \
  --output-partial-info-plist "$TMP/partial.plist" >/dev/null
