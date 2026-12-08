#!/usr/bin/env sh
# Tauri's beforeBuildCommand for an app using the staged native library.
set -eu
cd "$(dirname "$0")/.."
target="$1"
stage=native/RaumTerm/.build/bundle
report=frontend/dist/.vite/licenses.json

sh scripts/fetch-fonts.sh
(cd frontend && bun run build)
python3 -I -B scripts/bundle-notices.py --target "$target" \
  --native "$stage/THIRD-PARTY-NOTICES.native" --frontend "$report" \
  --out "$stage/THIRD-PARTY-NOTICES"
rm "$report"
