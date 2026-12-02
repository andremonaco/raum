"""Path-trace the raum mark with Blender (Cycles).

    blender -b -P scripts/icon/render.py -- --out mark.png --offset 137.2 --scale 3.277

Writes the extruded, bevelled mark and the shadow it drops on the tile as one
RGBA image with a transparent background (the shadow is a dark, translucent
layer under the mark). `--offset` / `--scale` place the 100-unit glyph box on
the 1024 canvas exactly like an SVG `translate(offset) scale(scale)` would, so
the result drops straight onto the tile artwork.

The top face keeps the flat logo's footprint; the body leans down-right
underneath it, which is what makes the walls visible from straight above.

Three renders, so that nothing has to be un-mixed afterwards:
  1. the mark alone - the tile is hidden from the camera but still mirrored in
     the lacquer and still bounces light into the walls;
  2. the tile alone, with the mark hidden from the camera but still shading it;
  3. the bare tile.
(2) / (3) is how much light the mark takes away from each point of the tile.
"""

import argparse
import json
import sys
import tempfile
from pathlib import Path

import bpy
import numpy as np

HERE = Path(__file__).resolve().parent
U = 0.01  # Blender units per glyph unit

p = argparse.ArgumentParser()
p.add_argument("--out", required=True)
p.add_argument("--offset", type=float, required=True)
p.add_argument("--scale", type=float, required=True)
p.add_argument("--size", type=int, default=2048, help="render size in px (the canvas is 1024 logical)")
p.add_argument("--samples", type=int, default=768)
p.add_argument("--height", type=float, default=11.0, help="extrusion height, glyph units")
p.add_argument("--bevel", type=float, default=1.3, help="edge radius, glyph units")
p.add_argument("--lean", type=float, default=0.5, help="base shift per unit of height")
p.add_argument("--step", type=float, default=1.3, help="inset of a raised top plate (0: plain body)")
p.add_argument("--step-height", type=float, default=0.9)
p.add_argument("--key-size", type=float, default=1.15)
p.add_argument("--sheen-lo", type=float, default=0.02)
p.add_argument("--sheen-hi", type=float, default=1.0)
p.add_argument("--shadow", type=float, default=1.15, help="shadow strength multiplier")
p.add_argument("--finish", choices=["ink", "pearl"], default="ink", help="pearl: the light mark for dark themes")
args = p.parse_args(sys.argv[sys.argv.index("--") + 1 :])

bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene
rings = json.loads((HERE / "outline.json").read_text())["rings"]


# --- the mark -------------------------------------------------------------------
def solid(name, z0, z1, radius, inset=0.0, top_z=None):
    """Extrude the outline from z0 to z1 (glyph units) with rounded edges.

    `inset` shrinks the outline. `top_z` is the height whose cross-section
    stays where the flat logo is; everything below it leans down-right.
    """
    curve = bpy.data.curves.new(name, "CURVE")
    curve.dimensions = "2D"
    curve.fill_mode = "BOTH"
    for ring in rings:
        pts = ring[:-1] if ring[0] == ring[-1] else ring
        sp = curve.splines.new("POLY")
        sp.points.add(len(pts) - 1)
        for point, (x, y) in zip(sp.points, pts):
            point.co = (x * U, -y * U, 0, 1)
        sp.use_cyclic_u = True
    r = radius * U
    # Blender's bevel rounds both rims; the lower one is sunk out of sight.
    lo, hi = z0 * U - r, z1 * U
    curve.extrude = (hi - lo) / 2 - r
    curve.bevel_depth = r
    curve.bevel_resolution = 12
    curve.offset = -r - inset * U  # the bevel grows the outline; pull it back
    obj = bpy.data.objects.new(name, curve)
    scene.collection.objects.link(obj)
    obj.location.z = (hi + lo) / 2
    bpy.ops.object.select_all(action="DESELECT")
    bpy.context.view_layer.objects.active = obj
    obj.select_set(True)
    bpy.ops.object.convert(target="MESH")
    bpy.ops.object.transform_apply(location=True)
    top = (top_z if top_z is not None else z1) * U
    for v in obj.data.vertices:
        d = (top - v.co.z) * args.lean
        v.co.x += d
        v.co.y -= d
    for poly in obj.data.polygons:
        poly.use_smooth = True
    obj.modifiers.new("wn", "WEIGHTED_NORMAL").keep_sharp = True
    return obj


def lacquer(name, color, roughness, coat_roughness, coat=1.0):
    mat = bpy.data.materials.new(name)
    mat.use_nodes = True
    bsdf = mat.node_tree.nodes["Principled BSDF"]
    bsdf.inputs["Base Color"].default_value = (*color, 1)
    bsdf.inputs["Roughness"].default_value = roughness
    bsdf.inputs["Coat Weight"].default_value = coat
    bsdf.inputs["Coat Roughness"].default_value = coat_roughness
    return mat


H = args.height
if args.finish == "pearl":  # the same mark in white lacquer
    ink = lacquer("ink", (0.62, 0.62, 0.64), 0.34, 0.07)
    graphite = lacquer("graphite", (0.36, 0.36, 0.39), 0.38, 0.10, coat=0.7)
else:
    ink = lacquer("ink", (0.010, 0.010, 0.014), 0.34, 0.07)  # piano-black top
    graphite = lacquer("graphite", (0.030, 0.030, 0.037), 0.38, 0.10, coat=0.7)  # satin body under it
if args.step > 0:
    body = solid("body", 0, H - args.step_height, args.bevel, top_z=H)
    plate = solid("plate", H - args.step_height - 0.6, H, min(args.bevel, 0.7), inset=args.step, top_z=H)
    body.data.materials.append(graphite)
    plate.data.materials.append(ink)
    parts = [body, plate]
else:
    parts = [solid("body", 0, H, args.bevel)]
    parts[0].data.materials.append(ink)

# --- the tile -------------------------------------------------------------------
bpy.ops.mesh.primitive_plane_add(size=40, location=(0.5, -0.5, 0))
tile = bpy.context.object
tmat = bpy.data.materials.new("tile")
tmat.use_nodes = True
tmat.node_tree.nodes["Principled BSDF"].inputs["Base Color"].default_value = (0.9, 0.9, 0.92, 1)
tmat.node_tree.nodes["Principled BSDF"].inputs["Roughness"].default_value = 0.6
tile.data.materials.append(tmat)

# --- studio ---------------------------------------------------------------------
center = bpy.data.objects.new("center", None)
center.location = (0.5, -0.5, 0)
scene.collection.objects.link(center)


def area(name, loc, size, power, color=(1, 1, 1), size_y=None):
    light = bpy.data.lights.new(name, "AREA")
    light.energy = power
    light.color = color
    light.size = size
    if size_y:
        light.shape = "RECTANGLE"
        light.size_y = size_y
    obj = bpy.data.objects.new(name, light)
    obj.location = loc
    scene.collection.objects.link(obj)
    con = obj.constraints.new("TRACK_TO")  # aim at the mark
    con.target = center
    con.track_axis = "TRACK_NEGATIVE_Z"
    con.up_axis = "UP_Y"
    return obj


area("key", (-0.6, 1.0, 2.1), args.key_size, 270)  # softbox, upper left: highlights + cast shadow
area("rim", (2.3, -2.2, 0.8), 0.4, 15, (0.82, 0.88, 1.0), size_y=2.6)  # cool strip, lower right
fill = area("fill", (0.5, -0.5, 3.2), 4.0, 22)  # overhead fill: softens the shadow, never mirrored
fill.visible_glossy = False

# Reflection card: the flat top face mirrors whatever hangs straight above it,
# so a gradient card there is what gives the face its diagonal sheen.
bpy.ops.mesh.primitive_plane_add(size=1, location=(0.5, -0.5, 6))
card = bpy.context.object
card.scale = (8, 8, 1)
card.visible_camera = card.visible_diffuse = card.visible_shadow = False
cmat = bpy.data.materials.new("card")
cmat.use_nodes = True
nt = cmat.node_tree
nt.nodes.clear()
coord = nt.nodes.new("ShaderNodeTexCoord")
coord.object = center
sep = nt.nodes.new("ShaderNodeSeparateXYZ")
diag = nt.nodes.new("ShaderNodeMath")  # low at the lower-right of the mark, high at the upper-left
diag.operation = "SUBTRACT"
ramp = nt.nodes.new("ShaderNodeMapRange")
ramp.interpolation_type = "SMOOTHERSTEP"
ramp.inputs["From Min"].default_value = -0.75
ramp.inputs["From Max"].default_value = 0.95
ramp.inputs["To Min"].default_value = args.sheen_lo
ramp.inputs["To Max"].default_value = args.sheen_hi
emit = nt.nodes.new("ShaderNodeEmission")
emit.inputs["Color"].default_value = (0.93, 0.95, 1.0, 1)
out = nt.nodes.new("ShaderNodeOutputMaterial")
nt.links.new(coord.outputs["Object"], sep.inputs[0])
nt.links.new(sep.outputs["Y"], diag.inputs[0])
nt.links.new(sep.outputs["X"], diag.inputs[1])
nt.links.new(diag.outputs[0], ramp.inputs["Value"])
nt.links.new(ramp.outputs["Result"], emit.inputs["Strength"])
nt.links.new(emit.outputs[0], out.inputs["Surface"])
card.data.materials.append(cmat)

world = bpy.data.worlds.new("world")
world.use_nodes = True
world.node_tree.nodes["Background"].inputs["Color"].default_value = (0.5, 0.52, 0.56, 1)
world.node_tree.nodes["Background"].inputs["Strength"].default_value = 0.13
scene.world = world

# --- camera: straight down, framing the 1024 canvas ------------------------------
cam = bpy.data.cameras.new("cam")
cam.type = "ORTHO"
cam.ortho_scale = 1024 / args.scale * U
c = (512 - args.offset) / args.scale * U
cam_obj = bpy.data.objects.new("cam", cam)
cam_obj.location = (c, -c, 10)
scene.collection.objects.link(cam_obj)
scene.camera = cam_obj

# --- render ---------------------------------------------------------------------
scene.render.engine = "CYCLES"
prefs = bpy.context.preferences.addons["cycles"].preferences
try:
    prefs.compute_device_type = "METAL"
    prefs.get_devices()
    for dev in prefs.devices:
        dev.use = True
    scene.cycles.device = "GPU"
except Exception:  # noqa: BLE001 - no GPU backend: the CPU renders the same image
    scene.cycles.device = "CPU"
scene.cycles.use_denoising = True
scene.cycles.filter_width = 1.2
scene.render.film_transparent = True
scene.render.resolution_x = scene.render.resolution_y = args.size
scene.render.resolution_percentage = 100
scene.render.image_settings.file_format = "OPEN_EXR"
scene.render.image_settings.color_mode = "RGBA"
scene.render.image_settings.color_depth = "32"
scene.view_settings.view_transform = "Standard"
scene.view_settings.look = "None"
tmp = Path(tempfile.mkdtemp(prefix="raum-icon-"))


def render(name, samples):
    """Render to a linear EXR and return it as a (size, size, 4) array, top row first."""
    scene.cycles.samples = samples
    scene.render.filepath = str(tmp / f"{name}.exr")
    bpy.ops.render.render(write_still=True)
    img = bpy.data.images.load(scene.render.filepath)
    px = np.empty(args.size * args.size * 4, dtype=np.float32)
    img.pixels.foreach_get(px)
    bpy.data.images.remove(img)
    return px.reshape(args.size, args.size, 4)[::-1]


tile.visible_camera = False
mark_px = render("mark", args.samples)  # premultiplied alpha
tile.visible_camera = True
for part in parts:
    part.visible_camera = False
shaded = render("shaded", args.samples)[..., :3]
for part in parts:
    part.hide_render = True
bare = render("bare", 64)[..., :3]

# --- composite ------------------------------------------------------------------
LUMA = np.array([0.2126, 0.7152, 0.0722], dtype=np.float32)
light = np.clip((shaded @ LUMA) / np.maximum(bare @ LUMA, 1e-4), 0.0, 1.0)
light = 1.0 - (1.0 - light) * args.shadow


def srgb(x):
    x = np.clip(x, 0.0, 1.0)
    return np.where(x <= 0.0031308, x * 12.92, 1.055 * np.power(x, 1 / 2.4) - 0.055)


# The shadow is stored as a dark layer whose alpha darkens the tile by the right
# amount when it is composited the ordinary (sRGB) way.
shadow_alpha = 1.0 - srgb(light)
shadow_rgb = np.array([8, 8, 20], dtype=np.float32) / 255
cov = np.clip(mark_px[..., 3], 0.0, 1.0)
mark_rgb = srgb(mark_px[..., :3] / np.maximum(cov, 1e-4)[..., None])
alpha = cov + (1.0 - cov) * shadow_alpha
rgb = (mark_rgb * cov[..., None] + shadow_rgb * ((1.0 - cov) * shadow_alpha)[..., None]) / np.maximum(
    alpha, 1e-4
)[..., None]
rgba = np.dstack([rgb, alpha]).astype(np.float32)

result = bpy.data.images.new("result", args.size, args.size, alpha=True)
result.colorspace_settings.name = "Non-Color"  # already encoded; write the numbers as they are
result.alpha_mode = "STRAIGHT"
result.pixels.foreach_set(rgba[::-1].ravel())
scene.render.image_settings.file_format = "PNG"
scene.render.image_settings.color_depth = "8"
scene.view_settings.view_transform = "Raw"
result.save_render(str(Path(args.out).resolve()), scene=scene)
