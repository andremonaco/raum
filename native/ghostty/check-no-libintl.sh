#!/bin/bash
# Check the linked Mach-O, including static symbols and dylib dependencies.
set -euo pipefail

lib="$1"
symbols="$(nm -j "$lib")"
deps="$(otool -L "$lib")"
if grep -E '^_+libintl_' <<< "$symbols" > /dev/null ||
  grep -E '(^|/)libintl([.[:space:]]|$)' <<< "$deps" > /dev/null; then
  echo "error: $lib contains or links GNU libintl" >&2
  exit 1
fi
