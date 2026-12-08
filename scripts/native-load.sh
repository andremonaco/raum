#!/usr/bin/env bash
# Loads a built libRaumTerm.dylib in a fresh process.
#
#   scripts/native-load.sh <path to libRaumTerm.dylib> [arm64|x86_64]
#
# The architecture defaults to this Mac's; x86_64 on Apple silicon runs under
# Rosetta. `task native:load` calls this, and so does release.yml's Intel job,
# which has no Task.
#
# A tiny C program, built for the library's architecture: dlopen (every
# dependency resolved, the code signature checked), the functions
# native_term.rs requires, and one call into the Swift code (with no session,
# `raum_grid_feed` returns at once).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd -P)"
lib="${1:-}"
arch="${2:-$(uname -m)}"

[ -n "$lib" ] || { echo "usage: $0 <libRaumTerm.dylib> [arm64|x86_64]" >&2; exit 2; }
case "$arch" in
  arm64 | x86_64) ;;
  *) echo "native-load: the architecture must be arm64 or x86_64, not '$arch'" >&2; exit 1 ;;
esac
test -f "$lib" || { echo "native-load: $lib does not exist" >&2; exit 1; }

dir="$root/native/RaumTerm/.build/load-check"
mkdir -p "$dir"
cat > "$dir/load.c" <<'EOF'
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>

static const char *const required[] = {
    "raum_grid_create", "raum_grid_apply", "raum_grid_feed",
    "raum_grid_set_overlays", "raum_grid_destroy",
    "raum_grid_search", "raum_grid_perform",
    "raum_grid_seed_begin", "raum_grid_seed_end",
};

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    void *lib = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    if (!lib) {
        fprintf(stderr, "dlopen: %s\n", dlerror());
        return 1;
    }
    for (size_t i = 0; i < sizeof required / sizeof *required; i++) {
        if (!dlsym(lib, required[i])) {
            fprintf(stderr, "missing symbol %s\n", required[i]);
            return 1;
        }
    }
    void (*feed)(const char *, const uint8_t *, intptr_t) =
        (void (*)(const char *, const uint8_t *, intptr_t))dlsym(lib, "raum_grid_feed");
    feed(NULL, NULL, 0);
    printf("loaded %s\n", argv[1]);
    return 0;
}
EOF
cc -arch "$arch" -o "$dir/load-$arch" "$dir/load.c"
if ! arch "-$arch" "$dir/load-$arch" "$lib"; then
  echo "native-load: $lib ($arch) does not load" >&2
  exit 1
fi
