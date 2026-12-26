#!/usr/bin/env python3
"""Draws the app's icon, a roll of film, and makes AppIcon.icns from it. See README.md.

The film is one sheet, from its inner end to the end of its tail. Seen from its near edge, it's a curve P(s), and a
point of the film at depth t shows at P(s) + t * AWAY. The film hides whatever is farther along that line, which is all
it takes to find the parts and edges that show.
"""

import math
import shutil
import subprocess
import tempfile
from pathlib import Path

from shapely import STRtree
from shapely.geometry import LineString, Polygon, box
from shapely.ops import unary_union

HERE = Path(__file__).parent

# Each color in light and dark.
COLORS = {
  "film": ("#ffffff", "#333333"),
  "outside": ("#e3e3e3", "#1b1b1b"),  # of the film, within the roll
  "inside": ("#c6c6c6", "#0f0f0f"),
  "shadow": ("#c6c6c6", "#0f0f0f"),
  "ink": ("#1c1c1c", "#ffffff"),
}
TILE = [("#f0f0f0", "#e3e3e3", "#ffffff"), ("#2c2c2c", "#1b1b1b", "#2c2c2c")]  # top, bottom, rim

# How things are seen: from above, at the corner.
ACROSS, DOWN, UP = 0.7071, 0.7071 * 0.72, 0.694
AWAY = (1.0, 1.4142 * 0.72 / 0.694)
HALF = 205  # half the film's width

# The mountains in a picture: how far across it, and how high.
TWO_PICTURES = [
  [(0, 0.50), (0.30, 0.76), (0.56, 0.54), (0.67, 0.63), (1, 0.38)],
  [(0, 0.30), (0.34, 0.17), (0.70, 0.46), (1, 0.30)],
]
ONE_PICTURE = [[(0, 0.34), (0.40, 0.84), (0.60, 0.50), (0.76, 0.64), (1, 0.30)]]

FULL = dict(
  size=590, line=5, radius=116, pitch=27, turns=3.17, end=455, pull=(135, 215),
  hole=(17, 20), corner=4, step=36, edge=13, after_holes=14,
  pictures=TWO_PICTURES, framed=True, length=300, gap=24, margin=13,
)  # fmt: skip
SMALL = dict(
  size=690, line=24, radius=140, pitch=74, turns=1.17, end=440, pull=(140, 200),
  hole=(46, 46), corner=9, step=112, edge=26, after_holes=30,
  pictures=ONE_PICTURE, framed=False, length=330, gap=40, margin=22,
)  # fmt: skip
TINY = dict(
  size=700, line=30, radius=140, pitch=74, turns=1.17, end=440, pull=(140, 200),
  hole=None, corner=0, step=0, edge=0, after_holes=0,
  pictures=ONE_PICTURE, framed=False, length=370, gap=56, margin=53,
)  # fmt: skip
DRAWINGS = {"full": FULL, "small": SMALL, "tiny": TINY}


def parts(shape):
  return [part for part in getattr(shape, "geoms", [shape]) if part.geom_type == "Polygon" and not part.is_empty]


def film_curve(o):
  """The film's near edge: around the roll from the inside, over its top, and down to the ground."""

  def coil(angle):  # from the top, and larger further in
    radius = o["radius"] - o["pitch"] * angle / 360
    return (-radius * math.sin(math.radians(angle)), radius * math.cos(math.radians(angle)))

  roll = [coil(half / 2) for half in range(int(720 * o["turns"]), -49, -2)]
  ground = min(z for _, z in roll) - 1
  before, a = roll[-2:]
  length = math.dist(a, before)
  pull_a, pull_d = o["pull"]
  b = tuple(a[k] + (a[k] - before[k]) / length * pull_a for k in (0, 1))
  c, d = (o["end"] - pull_d, ground), (o["end"], ground)
  tail = [
    tuple((1 - t) ** 3 * a[k] + 3 * (1 - t) ** 2 * t * b[k] + 3 * (1 - t) * t * t * c[k] + t**3 * d[k] for k in (0, 1))
    for t in (j / 90 for j in range(1, 91))
  ]
  return LineString(roll + tail), ground


def draw(o):
  """The drawing's shapes, back to front: (shape, color, width of its line). A shape without a color is only a line."""
  curve, ground = film_curve(o)
  whole, depth = curve.length, 2 * HALF
  n = int(whole / 1.5)
  at = [whole * k / n for k in range(n + 1)]
  points = [curve.interpolate(s).coords[0] for s in at]
  pieces = [LineString(points[k : k + 2]) for k in range(n)]
  tree = STRtree(pieces)

  def seen(p, own):
    """How far behind this point one can see before the film is in the way."""
    ray = LineString([(p[0] + r * AWAY[0], p[1] + r * AWAY[1]) for r in (0.01, depth)])
    hits = (ray.intersection(pieces[k]) for k in tree.query(ray) if k not in own)
    return min([depth] + [(hit.centroid.x - p[0]) / AWAY[0] for hit in hits if not hit.is_empty])

  def show(p, t):
    x, y, z = p[0], HALF - t, p[1]
    return ((x - y) * ACROSS, (x + y) * DOWN - z * UP)

  def strip(a, b, t):  # a little larger, so that strips side by side leave no gap
    return Polygon([show(a, 0), show(b, 0), show(b, t), show(a, t)]).buffer(0.45, join_style=2)

  faces = [(b[0] - a[0]) * AWAY[1] - (b[1] - a[1]) * AWAY[0] for a, b in zip(points, points[1:])]
  middles = [((a[0] + b[0]) / 2, (a[1] + b[1]) / 2) for a, b in zip(points, points[1:])]
  shown = [seen(middles[k], {k - 1, k, k + 1}) for k in range(n)]
  folds = [k for k in range(1, n) if faces[k - 1] * faces[k] < 0]  # where it turns out of sight
  outer = folds[-1]

  def region(ks):
    return unary_union([strip(points[k], points[k + 1], shown[k]) for k in ks if shown[k] > 0.05]).simplify(0.5)

  shapes = []
  floor = [strip((x, ground), (x + 2, ground), seen((x + 1, ground - 0.4), ())) for x in range(0, o["end"] - 1, 2)]
  shapes.append((unary_union(floor).simplify(0.5), "shadow", 0))
  shapes.append((region(k for k in range(n) if faces[k] < 0), "inside", 0))
  shapes.append((region(k for k in range(outer) if faces[k] > 0), "outside", 0))
  shapes.append((region(k for k in range(outer, n) if faces[k] > 0), "film", 0))

  # What's on the film, laid flat: along it, and across it.
  visible = unary_union([box(at[k], HALF - shown[k], at[k + 1] + 0.01, HALF) for k in range(outer, n) if faces[k] > 0])

  def on_film(shape):
    outlines = [part.exterior.segmentize(5).coords for part in parts(shape.intersection(visible).buffer(0))]
    return unary_union(
      [Polygon([show(curve.interpolate(s).coords[0], HALF - y) for s, y in line]).buffer(0) for line in outlines]
    )

  across = 0
  if o["hole"]:
    long, across = o["hole"]
    corner = o["corner"]
    s = whole - o["after_holes"] - long
    while s > at[outer] + 9 + long:  # any closer to the fold, and a hole is only a smudge
      for y in (-HALF + o["edge"], HALF - o["edge"] - across):
        hole = box(s + corner, y + corner, s + long - corner, y + across - corner).buffer(corner, quad_segs=8)
        shapes.append((on_film(hole), "ink", 0))
      s -= o["step"]

  side = HALF - o["edge"] - across - o["margin"]
  end = whole - o["gap"]
  for ridge in o["pictures"]:
    frame = box(end - o["length"], -side, end, side).intersection(box(at[outer], -HALF, whole, HALF))
    if o["framed"]:
      shapes.append((on_film(frame), "film", o["line"]))
    mountains = Polygon([(end - h * o["length"], (2 * t - 1) * side) for t, h in ridge] + [(end, side), (end, -side)])
    shapes.append((on_film(mountains.intersection(frame)), "ink", 0))
    end -= o["length"] + o["gap"]

  # Every edge of the film that shows.
  edges, far = [], []
  for k in range(n):
    if shown[k] >= depth - 0.01:
      far += [show(points[k], depth), show(points[k + 1], depth)]
    elif far:
      edges.append(far)
      far = []
  edges += [far] if far else []
  edges.append([show(points[n], 0), show(points[n], depth)])
  edges.append([show(points[0], 0), show(points[0], seen(points[0], {0, 1}))])
  for k in folds:
    t = seen(points[k], range(k - 14, k + 15))
    if t > 2:
      edges.append([show(points[k], 0), show(points[k], t)])
  edges.append([show(p, 0) for p in points])
  return shapes + [(LineString(edge).simplify(0.1), None, o["line"]) for edge in edges]


def svg(name, dark):
  shapes = [shape for shape in draw(DRAWINGS[name]) if not shape[0].is_empty]
  bounds = [shape.bounds for shape, _, _ in shapes]
  left, top = min(b[0] for b in bounds), min(b[1] for b in bounds)
  right, bottom = max(b[2] for b in bounds), max(b[3] for b in bounds)
  scale = DRAWINGS[name]["size"] / max(right - left, bottom - top)

  def path(coords, close):
    spots = [
      f"{512 + (x - (left + right) / 2) * scale:.1f} {512 + (y - (top + bottom) / 2) * scale:.1f}" for x, y in coords
    ]
    return "M" + " L".join(spots) + ("Z" if close else "")

  ink = COLORS["ink"][dark]
  lines = []
  for shape, color, width in shapes:
    if color:
      rings = [ring for part in parts(shape) for ring in (part.exterior, *part.interiors)]
      d = "".join(path(ring.simplify(0.12).coords[:-1], True) for ring in rings)
    else:
      d = path(shape.coords, False)
    stroke = f' stroke="{ink}" stroke-width="{width}" stroke-linejoin="round" stroke-linecap="round"' if width else ""
    lines.append(f'<path d="{d}" fill="{COLORS[color][dark] if color else "none"}"{stroke}/>')
  high, low, rim = TILE[dark]
  body = "\n".join(lines)
  return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">
<defs><filter id="shadow" x="-10%" y="-10%" width="120%" height="130%"><feDropShadow dx="0" dy="10" stdDeviation="12" flood-opacity="0.3"/></filter><linearGradient id="tile" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{high}"/><stop offset="1" stop-color="{low}"/></linearGradient></defs>
<rect x="100" y="100" width="824" height="824" rx="185" fill="url(#tile)" filter="url(#shadow)"/>
<rect x="102" y="102" width="820" height="820" rx="183" fill="none" stroke="{rim}" stroke-width="4"/>
{body}
</svg>
"""


def icns():
  """The light icon, with the drawing that suits each size."""
  with tempfile.TemporaryDirectory() as folder:
    iconset = Path(folder) / "AppIcon.iconset"
    iconset.mkdir()
    for points in (16, 32, 128, 256, 512):
      for scale in (1, 2):
        pixels = points * scale
        name = "tiny" if pixels <= 32 else "small" if pixels <= 64 else "full"
        out = iconset / f"icon_{points}x{points}{'@2x' if scale == 2 else ''}.png"
        size = ["-w", str(pixels), "-h", str(pixels)]
        subprocess.run(["rsvg-convert", *size, HERE / f"{name}-light.svg", "-o", out], check=True)
    subprocess.run(["iconutil", "-c", "icns", iconset, "-o", HERE / "AppIcon.icns"], check=True)


if __name__ == "__main__":
  if not shutil.which("rsvg-convert"):
    raise SystemExit("rsvg-convert is missing: brew install librsvg")
  for name in DRAWINGS:
    for dark, mode in enumerate(("light", "dark")):
      (HERE / f"{name}-{mode}.svg").write_text(svg(name, dark))
  icns()
