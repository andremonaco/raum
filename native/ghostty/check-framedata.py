"""Checks the one binary file in libghostty-spm's patch stack.

Patch 0003 commits src/build/framegen/framedata.compressed (the frames of
Ghostty's `+boo` animation) instead of building and running Ghostty's
framegen tool. This checks that the file holds exactly what framegen
(src/build/framegen/main.c) makes from Ghostty's own frames/*.txt: the frames
in strcmp order joined by 0x01, raw deflate (-MAX_WBITS). The content must
match; the compressed bytes are compared too, for the log only, because they
depend on the zlib version.

Usage: python3 -I check-framedata.py <ghostty>/src/build/framegen
"""

import os
import sys
import zlib

framegen = sys.argv[1]
frames = os.path.join(framegen, "frames")
with open(os.path.join(framegen, "framedata.compressed"), "rb") as f:
    blob = f.read()

names = sorted(
    (n for n in os.listdir(frames) if len(n) > 4 and n.endswith(".txt")),
    key=lambda n: n.encode(),
)
parts = []
for name in names:
    with open(os.path.join(frames, name), "rb") as f:
        parts.append(f.read())
joined = b"\x01".join(parts)

inflate = zlib.decompressobj(-zlib.MAX_WBITS)
data = inflate.decompress(blob) + inflate.flush()
if data != joined or inflate.unused_data:
    sys.exit(
        f"framedata.compressed is not framegen's output for the {len(names)} frames: "
        f"{len(data)} bytes inflated, {len(joined)} expected, "
        f"{len(inflate.unused_data)} trailing"
    )

deflate = zlib.compressobj(
    zlib.Z_DEFAULT_COMPRESSION, zlib.DEFLATED, -zlib.MAX_WBITS, 8, zlib.Z_DEFAULT_STRATEGY
)
same = deflate.compress(joined) + deflate.flush() == blob
print(
    f"framedata.compressed: {len(names)} frames, {len(joined)} bytes, content matches the "
    f"frames; recompressed with zlib {zlib.ZLIB_RUNTIME_VERSION}: "
    f"{'byte-identical' if same else 'different bytes (zlib version)'}"
)
