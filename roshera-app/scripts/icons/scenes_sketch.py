"""Sketch tool icons (2026-12-13, Varun: "expand them and make more").

Every sketch tool in the sketch tab gets a rendered icon in the same CAD
style as the modelling tools: an upright sketch panel seen in the iso view,
with meaning colours carried over from `render.MATERIALS`:

  * feature (yellow) -- the curve the tool makes
  * ink (dark)       -- geometry already in the sketch that the tool uses
  * stop (red)       -- the piece the tool removes
  * go (green)       -- a direction: move, extend, offset, rotate
  * node (white)     -- the points the user clicks

Coordinates are the panel's own: x right, y up, z out of the panel toward
the viewer; the panel spans about [-0.95, 0.95] in x and y.
"""
import math

import numpy as np

from scenes import Scene, _upright
from sdf import V, arrow, box, capsule, near, sphere, union

STROKE = 0.08       # radius of a drawn curve
THIN = 0.045        # radius of a guide (construction, control polygon)
NODE = 0.135        # radius of a clicked point
MASK_EPS = 0.04


# --------------------------------------------------------------------------
# 2D curve distances (unsigned, in the panel plane) and their raised tubes
# --------------------------------------------------------------------------

def _xy(p):
    return p[..., :2]


def _tube(d2, r=STROKE):
    """A round tube of radius r along the 2D curve whose unsigned distance is d2."""
    return lambda p: np.sqrt(d2(p) ** 2 + p[..., 2] ** 2) - r


def _seg_d(a, b):
    a, b = np.array(a, float), np.array(b, float)
    ab = b - a
    ll = float(ab @ ab)

    def d(p):
        q = _xy(p) - a
        t = np.clip((q @ ab) / ll, 0, 1)
        return np.linalg.norm(q - t[..., None] * ab, axis=-1)
    return d


def _poly_d(pts, closed=False):
    segs = [_seg_d(pts[i], pts[i + 1]) for i in range(len(pts) - 1)]
    if closed:
        segs.append(_seg_d(pts[-1], pts[0]))
    return lambda p: np.min(np.stack([s(p) for s in segs], 0), 0)


def _circle_d(c, r):
    c = np.array(c, float)
    return lambda p: np.abs(np.linalg.norm(_xy(p) - c, axis=-1) - r)


def _arc_d(c, r, a0, a1):
    """Arc from angle a0 to a1 (radians, counter-clockwise, a1 > a0)."""
    c = np.array(c, float)
    mid, half = (a0 + a1) / 2, (a1 - a0) / 2
    e0 = c + r * np.array([math.cos(a0), math.sin(a0)])
    e1 = c + r * np.array([math.cos(a1), math.sin(a1)])

    def d(p):
        q = _xy(p) - c
        ang = np.arctan2(q[..., 1], q[..., 0])
        off = np.abs((ang - mid + math.pi) % (2 * math.pi) - math.pi)
        on_arc = np.abs(np.linalg.norm(q, axis=-1) - r)
        ends = np.minimum(np.linalg.norm(_xy(p) - e0, axis=-1), np.linalg.norm(_xy(p) - e1, axis=-1))
        return np.where(off <= half, on_arc, ends)
    return d


def _ellipse_d(c, a, b):
    c = np.array(c, float)

    def d(p):
        q = (_xy(p) - c) / np.array([a, b])
        return np.abs(np.linalg.norm(q, axis=-1) - 1) * min(a, b)
    return d


def _bezier_pts(ctrl, n=18):
    ctrl = [np.array(c, float) for c in ctrl]
    out = []
    for i in range(n + 1):
        t = i / n
        pts = list(ctrl)
        while len(pts) > 1:
            pts = [pts[k] * (1 - t) + pts[k + 1] * t for k in range(len(pts) - 1)]
        out.append(pts[0])
    return out


def _catmull_pts(pts, per=6):
    """A smooth curve through every point (Catmull-Rom), sampled."""
    p = [np.array(x, float) for x in pts]
    p = [p[0] * 2 - p[1]] + p + [p[-1] * 2 - p[-2]]
    out = []
    for i in range(1, len(p) - 2):
        p0, p1, p2, p3 = p[i - 1], p[i], p[i + 1], p[i + 2]
        for k in range(per):
            t = k / per
            out.append(0.5 * ((2 * p1) + (-p0 + p2) * t + (2 * p0 - 5 * p1 + 4 * p2 - p3) * t * t
                              + (-p0 + 3 * p1 - 3 * p2 + p3) * t ** 3))
    out.append(p[-2])
    return out


def _dashed_d(a, b, dash=0.22, gap=0.12, dot=False):
    """A dashed (or dash-dot) segment: the dashes as separate pieces."""
    a, b = np.array(a, float), np.array(b, float)
    length = float(np.linalg.norm(b - a))
    u = (b - a) / length
    pieces, s = [], 0.0
    while s < length:
        e = min(s + dash, length)
        pieces.append(_seg_d(a + u * s, a + u * e))
        s = e + gap
        if dot and s < length:
            m = min(s + 0.02, length)
            pieces.append(_seg_d(a + u * s, a + u * m))
            s = m + gap
    return lambda p: np.min(np.stack([d(p) for d in pieces], 0), 0)


def _union_d(*ds):
    return lambda p: np.min(np.stack([d(p) for d in ds], 0), 0)


# --------------------------------------------------------------------------
# The panel and the scene builder
# --------------------------------------------------------------------------

def _plate(p):
    return box(p, V(0, 0, -0.1), V(0.95, 0.95, 0.04))


def _nodes(pts):
    def f(p):
        d = None
        for x, y in pts:
            c = sphere(p, V(x, y, 0.02), NODE)
            d = c if d is None else union(d, c)
        return d
    return f


def _arrow2(a, b, r=0.05):
    """A green direction arrow lying just in front of the panel."""
    a3, b3 = V(a[0], a[1], 0.05), V(b[0], b[1], 0.05)
    return lambda p: arrow(p, a3, b3, r)


def sk(layers, nodes=(), extra=None):
    """Build an upright sketch scene.

    `layers` is a list of (field, material): fields are 3D distance
    functions in panel coordinates, usually `_tube(...)` of a 2D curve.
    `extra` is an optional solid (panel coordinates) drawn as part body.
    """
    parts = [f for f, _ in layers]
    node_f = _nodes(nodes) if nodes else None

    def whole(p):
        d = _plate(p)
        for f in parts:
            d = union(d, f(p))
        if node_f is not None:
            d = union(d, node_f(p))
        if extra is not None:
            d = union(d, extra(p))
        return d

    masks = {}
    for f, material in layers:
        prev = masks.get(material)
        mask = (lambda f: lambda p: near(f(p), MASK_EPS))(f)
        masks[material] = mask if prev is None else (lambda a, b: lambda p: a(p) | b(p))(prev, mask)
    if node_f is not None:
        masks["node"] = lambda p: near(node_f(p), MASK_EPS)
    return Scene(_upright(whole), {m: _upright(f) for m, f in masks.items()})


Y, K, R, G = "feature", "ink", "stop", "go"


def _rot(pt, ang, c=(0.0, 0.0)):
    x, y = pt[0] - c[0], pt[1] - c[1]
    ca, sa = math.cos(ang), math.sin(ang)
    return (c[0] + x * ca - y * sa, c[1] + x * sa + y * ca)


# --------------------------------------------------------------------------
# Draw
# --------------------------------------------------------------------------

def s_centerline():
    a, b = (-0.7, -0.55), (0.7, 0.55)
    return sk([(_tube(_dashed_d(a, b, 0.34, 0.17, dot=True)), Y)], [a, b])


def s_construction_line():
    # An infinite line: dashed right across the panel, through one point.
    return sk([(_tube(_dashed_d((-0.88, -0.62), (0.88, 0.62), 0.2, 0.17)), Y)], [(0.0, 0.0)])


def s_center_rectangle():
    hx, hy = 0.6, 0.42
    rect = [(-hx, -hy), (hx, -hy), (hx, hy), (-hx, hy)]
    return sk([(_tube(_poly_d(rect, closed=True)), Y),
               (_tube(_dashed_d((0, 0), (hx, hy), 0.12, 0.08), THIN), K)],
              [(0.0, 0.0), (hx, hy)])


def s_3pt_rectangle():
    ang = math.radians(24)
    base = [(-0.55, -0.25), (0.45, -0.25), (0.45, 0.32), (-0.55, 0.32)]
    rect = [_rot(q, ang, (0.0, 0.0)) for q in base]
    return sk([(_tube(_poly_d(rect, closed=True)), Y)], [rect[0], rect[1], rect[2]])


def s_arc_3pt():
    c, r = (0.0, -0.35), 0.75
    a0, a1 = math.radians(15), math.radians(165)
    ends = [(c[0] + r * math.cos(a), c[1] + r * math.sin(a)) for a in (a0, (a0 + a1) / 2, a1)]
    return sk([(_tube(_arc_d(c, r, a0, a1)), Y)], ends)


def s_arc_center():
    c, r = (-0.35, -0.35), 0.85
    a0, a1 = math.radians(0), math.radians(90)
    e0 = (c[0] + r, c[1])
    e1 = (c[0], c[1] + r)
    return sk([(_tube(_arc_d(c, r, a0, a1)), Y),
               (_tube(_union_d(_seg_d(c, e0), _seg_d(c, e1)), THIN), K)],
              [c, e0, e1])


def s_arc_tangent():
    # A line, and an arc leaving its end along the same direction.
    start, end = (-0.8, -0.45), (0.05, -0.45)
    c, r = (0.05, 0.05), 0.5
    return sk([(_tube(_seg_d(start, end)), K),
               (_tube(_arc_d(c, r, -math.pi / 2, math.radians(110))), Y)],
              [end, (c[0] + r * math.cos(math.radians(110)), c[1] + r * math.sin(math.radians(110)))])


def s_circle_2pt():
    r = 0.55
    a, b = (-r * 0.8, -r * 0.6), (r * 0.8, r * 0.6)
    return sk([(_tube(_circle_d((0, 0), r)), Y),
               (_tube(_dashed_d(a, b, 0.12, 0.08), THIN), K)], [a, b])


def s_circle_3pt():
    r = 0.6
    pts = [(r * math.cos(a), r * math.sin(a)) for a in (math.radians(200), math.radians(-30), math.radians(95))]
    return sk([(_tube(_circle_d((0, 0), r)), Y)], pts)


def s_circle_tangent_2():
    # Two lines meeting at a corner, and the circle that touches both.
    corner = (-0.75, -0.6)
    l1 = (0.85, -0.6)
    l2 = _rot((0.85, -0.6), math.radians(55), corner)
    half = math.radians(27.5)
    dist = 0.95
    c = (corner[0] + dist * math.cos(half), corner[1] + dist * math.sin(half))
    r = dist * math.sin(half)
    return sk([(_tube(_union_d(_seg_d(corner, l1), _seg_d(corner, l2))), K),
               (_tube(_circle_d(c, r)), Y)])


def s_circle_tangent_3():
    tri = [(-0.8, -0.6), (0.8, -0.6), (0.0, 0.75)]
    a = np.array(tri, float)
    side = [np.linalg.norm(a[1] - a[2]), np.linalg.norm(a[2] - a[0]), np.linalg.norm(a[0] - a[1])]
    per = sum(side)
    c = (side[0] * a[0] + side[1] * a[1] + side[2] * a[2]) / per
    s = per / 2
    area = abs((a[1][0] - a[0][0]) * (a[2][1] - a[0][1]) - (a[2][0] - a[0][0]) * (a[1][1] - a[0][1])) / 2
    r = area / s
    return sk([(_tube(_poly_d(tri, closed=True)), K), (_tube(_circle_d(tuple(c), r)), Y)])


def s_ellipse():
    a, b = 0.72, 0.42
    return sk([(_tube(_ellipse_d((0, 0), a, b)), Y)], [(0.0, 0.0), (a, 0.0), (0.0, b)])


def s_polygon():
    r = 0.65
    pts = [(r * math.cos(math.radians(90 + 60 * k)), r * math.sin(math.radians(90 + 60 * k))) for k in range(6)]
    return sk([(_tube(_poly_d(pts, closed=True)), Y)], [(0.0, 0.0), pts[0]])


def s_slot():
    a, b, r = (-0.45, 0.0), (0.45, 0.0), 0.32
    d_axis = _seg_d(a, b)
    return sk([(_tube(lambda p: np.abs(d_axis(p) - r)), Y)], [a, b])


def s_arc_slot():
    c, rm, w = (0.0, -0.55), 0.85, 0.22
    a0, a1 = math.radians(40), math.radians(140)
    axis = _arc_d(c, rm, a0, a1)
    ends = [(c[0] + rm * math.cos(a), c[1] + rm * math.sin(a)) for a in (a0, a1)]
    return sk([(_tube(lambda p: np.abs(axis(p) - w)), Y)], ends)


def s_spline():
    ctrl = [(-0.8, -0.5), (-0.3, 0.7), (0.3, -0.7), (0.8, 0.5)]
    return sk([(_tube(_poly_d(_bezier_pts(ctrl))), Y),
               (_tube(_poly_d(ctrl), THIN), K)], ctrl)


def s_spline_fit():
    pts = [(-0.8, -0.3), (-0.3, 0.45), (0.25, -0.35), (0.8, 0.35)]
    return sk([(_tube(_poly_d(_catmull_pts(pts))), Y)], pts)


def s_conic():
    a, apex, b = (-0.8, -0.55), (0.0, 0.75), (0.8, -0.55)
    # A rational quadratic with rho ~ 0.6, sampled.
    w = 1.3
    pts = []
    for i in range(19):
        t = i / 18
        b0, b1, b2 = (1 - t) ** 2, 2 * t * (1 - t) * w, t ** 2
        s = b0 + b1 + b2
        pts.append(((b0 * a[0] + b1 * apex[0] + b2 * b[0]) / s, (b0 * a[1] + b1 * apex[1] + b2 * b[1]) / s))
    return sk([(_tube(_poly_d(pts)), Y),
               (_tube(_union_d(_dashed_d(a, apex, 0.12, 0.08), _dashed_d(apex, b, 0.12, 0.08)), THIN), K)],
              [a, b, apex])


def s_text():
    # "A" and "b" in strokes: text laid out as sketch curves.
    a_l = _union_d(_seg_d((-0.75, -0.55), (-0.45, 0.6)), _seg_d((-0.45, 0.6), (-0.15, -0.55)),
                   _seg_d((-0.63, -0.1), (-0.27, -0.1)))
    b_l = _union_d(_seg_d((0.15, -0.55), (0.15, 0.6)), _circle_d((0.43, -0.27), 0.28))
    return sk([(_tube(_union_d(a_l, b_l)), Y)])


# --------------------------------------------------------------------------
# Modify
# --------------------------------------------------------------------------

def s_trim():
    # Two crossing lines; the piece past the crossing is removed (red).
    keep = _union_d(_seg_d((-0.8, -0.1), (0.1, -0.1)), _seg_d((0.1, -0.75), (0.1, 0.75)))
    cut = _seg_d((0.22, -0.1), (0.85, -0.1))
    return sk([(_tube(keep), K), (_tube(cut), R)])


def s_extend():
    wall = _seg_d((0.65, -0.8), (0.65, 0.8))
    line = _seg_d((-0.85, -0.2), (0.0, -0.2))
    grow = _dashed_d((0.08, -0.2), (0.58, -0.2), 0.14, 0.07)
    return sk([(_tube(_union_d(wall, line)), K), (_tube(grow), Y),
               (_arrow2((0.0, 0.2), (0.5, 0.2)), G)])


def s_break():
    # One line made two at a clicked point.
    return sk([(_tube(_seg_d((-0.85, -0.4), (-0.18, -0.08))), K),
               (_tube(_seg_d((0.22, 0.11), (0.85, 0.4))), Y)], [(0.02, 0.015)])


def s_join():
    # Two pieces made one: green arrows pulling the gap shut.
    return sk([(_tube(_seg_d((-0.85, -0.2), (0.85, -0.2))), Y),
               (_arrow2((-0.55, 0.3), (-0.08, 0.3)), G),
               (_arrow2((0.55, 0.3), (0.08, 0.3)), G)], [(0.0, -0.2)])


def s_fillet():
    r = 0.7
    corner_x, corner_y = 0.6, 0.55
    lines = _union_d(_seg_d((-0.8, corner_y), (corner_x - r, corner_y)),
                     _seg_d((corner_x, corner_y - r), (corner_x, -0.8)))
    gone = _union_d(_seg_d((corner_x - r, corner_y), (corner_x, corner_y)),
                    _seg_d((corner_x, corner_y), (corner_x, corner_y - r)))
    arc = _arc_d((corner_x - r, corner_y - r), r, 0, math.pi / 2)
    return sk([(_tube(lines), K), (_tube(gone, THIN * 0.7), R), (_tube(arc), Y)])


def s_chamfer():
    c = 0.7
    corner_x, corner_y = 0.6, 0.55
    lines = _union_d(_seg_d((-0.8, corner_y), (corner_x - c, corner_y)),
                     _seg_d((corner_x, corner_y - c), (corner_x, -0.8)))
    gone = _union_d(_seg_d((corner_x - c, corner_y), (corner_x, corner_y)),
                    _seg_d((corner_x, corner_y), (corner_x, corner_y - c)))
    cut = _seg_d((corner_x - c, corner_y), (corner_x, corner_y - c))
    return sk([(_tube(lines), K), (_tube(gone, THIN * 0.7), R), (_tube(cut), Y)])


def s_offset():
    inner = _arc_d((0.0, -0.75), 0.6, math.radians(15), math.radians(165))
    outer = _arc_d((0.0, -0.75), 1.05, math.radians(25), math.radians(155))
    return sk([(_tube(inner), K), (_tube(outer), Y),
               (_arrow2((0.0, -0.1), (0.0, 0.25)), G)])


def s_mirror():
    axis = _dashed_d((0.0, -0.85), (0.0, 0.85), 0.2, 0.08, dot=True)
    left = [(-0.75, -0.5), (-0.2, -0.5), (-0.45, 0.45)]
    right = [(-x, y) for x, y in left]
    return sk([(_tube(axis, THIN), K), (_tube(_poly_d(left, closed=True)), K),
               (_tube(_poly_d(right, closed=True)), Y)])


def s_linear_pattern():
    r = 0.17
    xs = (-0.6, 0.0, 0.6)
    first = _circle_d((xs[0], -0.15), r)
    rest = _union_d(*[_circle_d((x, -0.15), r) for x in xs[1:]])
    return sk([(_tube(first), K), (_tube(rest), Y),
               (_arrow2((-0.6, 0.35), (0.65, 0.35)), G)])


def s_circular_pattern():
    rr, r = 0.55, 0.16
    angs = [math.radians(90 + 72 * k) for k in range(5)]
    first = _circle_d((rr * math.cos(angs[0]), rr * math.sin(angs[0])), r)
    rest = _union_d(*[_circle_d((rr * math.cos(a), rr * math.sin(a)), r) for a in angs[1:]])
    return sk([(_tube(first), K), (_tube(rest), Y)], [(0.0, 0.0)])


def s_move():
    sq = [(-0.25, -0.25), (0.25, -0.25), (0.25, 0.25), (-0.25, 0.25)]

    def arm(a, b):
        return _arrow2(a, b, 0.045)
    arms = [arm((0, 0.3), (0, 0.85)), arm((0, -0.3), (0, -0.85)), arm((0.3, 0), (0.85, 0)), arm((-0.3, 0), (-0.85, 0))]
    return sk([(_tube(_poly_d(sq, closed=True)), Y)] + [(a, G) for a in arms])


def s_rotate():
    sq = [_rot(q, math.radians(20)) for q in [(-0.3, -0.3), (0.3, -0.3), (0.3, 0.3), (-0.3, 0.3)]]
    ring = _arc_d((0, 0), 0.72, math.radians(-30), math.radians(200))
    head_at = (0.72 * math.cos(math.radians(-30)), 0.72 * math.sin(math.radians(-30)))
    tip = _rot(head_at, math.radians(-25))
    return sk([(_tube(_poly_d(sq, closed=True)), Y), (_tube(ring, THIN + 0.01), G),
               (_arrow2(head_at, tip, 0.05), G)], [(0.0, 0.0)])


def s_scale():
    small = [(-0.75, -0.7), (-0.25, -0.7), (-0.25, -0.2), (-0.75, -0.2)]
    big = [(-0.75, -0.7), (0.75, -0.7), (0.75, 0.75), (-0.75, 0.75)]
    return sk([(_tube(_poly_d(small, closed=True)), K), (_tube(_poly_d(big, closed=True)), Y),
               (_arrow2((-0.2, -0.15), (0.45, 0.45)), G)], [(-0.75, -0.7)])


def s_project():
    # A part edge in front of the panel, and its shadow drawn onto the
    # sketch as a curve: model edges brought into the sketch.
    def block(p):
        return box(p, V(0.15, 0.25, 0.85), V(0.45, 0.3, 0.12))
    shadow = _poly_d([(-0.3, -0.05), (0.6, -0.05), (0.6, 0.55), (-0.3, 0.55)], closed=True)
    return sk([(_tube(shadow), Y), (_arrow2((-0.55, 0.5), (-0.55, -0.3)), G)],
              extra=block)


SKETCH_TOOLS = {
    "sketch-centerline": s_centerline,
    "sketch-construction-line": s_construction_line,
    "sketch-center-rectangle": s_center_rectangle,
    "sketch-3pt-rectangle": s_3pt_rectangle,
    "sketch-arc-3pt": s_arc_3pt,
    "sketch-arc-center": s_arc_center,
    "sketch-arc-tangent": s_arc_tangent,
    "sketch-circle-2pt": s_circle_2pt,
    "sketch-circle-3pt": s_circle_3pt,
    "sketch-circle-tangent-2": s_circle_tangent_2,
    "sketch-circle-tangent-3": s_circle_tangent_3,
    "sketch-ellipse": s_ellipse,
    "sketch-polygon": s_polygon,
    "sketch-slot": s_slot,
    "sketch-arc-slot": s_arc_slot,
    "sketch-spline": s_spline,
    "sketch-spline-fit": s_spline_fit,
    "sketch-conic": s_conic,
    "sketch-text": s_text,
    "sketch-trim": s_trim,
    "sketch-extend": s_extend,
    "sketch-break": s_break,
    "sketch-join": s_join,
    "sketch-fillet": s_fillet,
    "sketch-chamfer": s_chamfer,
    "sketch-offset": s_offset,
    "sketch-mirror": s_mirror,
    "sketch-linear-pattern": s_linear_pattern,
    "sketch-circular-pattern": s_circular_pattern,
    "sketch-move": s_move,
    "sketch-rotate": s_rotate,
    "sketch-scale": s_scale,
    "sketch-project": s_project,
}
