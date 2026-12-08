# /// script
# requires-python = ">=3.11"
# dependencies = ["shapely>=2"]
# ///
"""Outline of the raum mark as polygons, for scripts/icon/render.py.

The mark is the RaumLogo glyph: a square and three rays that fan from one
corner, drawn as 13-unit round strokes in a 100-unit box, mirrored so the rays
start top-left, and tilted +10 degrees. This turns the strokes into one filled
shape (outer ring + holes) and writes it as JSON in glyph units, y pointing
down like SVG.

    uv run scripts/icon/outline.py > scripts/icon/outline.json
"""

import json
import sys

from shapely import affinity
from shapely.geometry import LineString
from shapely.ops import unary_union

STROKE = 13.0
# Rounds the concave corners where strokes meet, so the bevel has a fillet to
# follow instead of a knife-edge crease. Convex corners are unaffected.
FILLET = 1.6

SEGMENTS = [
    ((2, 2), (98, 2)),
    ((98, 2), (98, 98)),
    ((98, 98), (2, 98)),
    ((2, 98), (2, 2)),
    ((98, 2), (2, 50)),
    ((98, 2), (2, 98)),
    ((98, 2), (50, 98)),
]

shape = unary_union([LineString(s).buffer(STROKE / 2, quad_segs=48) for s in SEGMENTS])
shape = shape.buffer(FILLET, quad_segs=48).buffer(-FILLET, quad_segs=48)
# Same order as the SVG transform list: mirror first, then rotate.
shape = affinity.scale(shape, xfact=-1, yfact=1, origin=(50, 50))
shape = affinity.rotate(shape, 10, origin=(50, 50))  # y-down, so +10 is clockwise on screen
shape = shape.simplify(0.001)

rings = [list(shape.exterior.coords)] + [list(r.coords) for r in shape.interiors]
json.dump({"rings": [[[round(x, 4), round(y, 4)] for x, y in r] for r in rings]}, sys.stdout)
