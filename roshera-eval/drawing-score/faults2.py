"""Second set of one-fault sheets, for the parts of the reader and the rules the first plate does not touch: chamfers,
the hole table, ordinates, a section and a bolt circle. Same SVG classes, through the real reader."""
import math
from faults import STYLE

MORE = """.hole-tag { font: 5.0px sans-serif; text-anchor: middle; } .hole-table-text { font: 5.0px sans-serif; }
.datum-marker-label { font: 5.0px sans-serif; } .cutting-plane-label { font: 5.0px sans-serif; text-anchor: middle; }
.view .hatch { stroke-width: 0.25; } """
TABLE = {"A1": (20, 15, 8, "THRU"), "A2": (75, 42, 8, "THRU")}


def bracket(path):
    """100 x 60 x 10 plate, four 5 x 45 deg corners, two O8 through, one O6 through with O12 counterbore 4 deep."""
    import cadquery as cq
    b = cq.Workplane("XY").box(100, 60, 10, centered=False).edges("|Z").chamfer(5)
    for x, y, d, _ in TABLE.values():
        b = b.cut(cq.Workplane("XY", origin=(x, y, -1)).circle(d / 2).extrude(20))
    b = b.cut(cq.Workplane("XY", origin=(50, 25, -1)).circle(3).extrude(20))
    b = b.cut(cq.Workplane("XY", origin=(50, 25, 6)).circle(6).extrude(20))
    cq.exporters.export(b, path)


def ring(path):
    """O80 x 10 disc, O30 bore, four O6 on a O60 circle."""
    import cadquery as cq
    b = cq.Workplane("XY").circle(40).circle(15).extrude(10)
    for x, y in ((30, 0), (0, 30), (-30, 0), (0, -30)):
        b = b.cut(cq.Workplane("XY", origin=(x, y, -1)).circle(3).extrude(20))
    cq.exporters.export(b, path)


def sided(path):
    """100 x 60 x 10 plate, one O6 blind 5 deep from the top at (30, 20), one O8 through at (75, 42)."""
    import cadquery as cq
    b = cq.Workplane("XY").box(100, 60, 10, centered=False)
    b = b.cut(cq.Workplane("XY", origin=(30, 20, 5)).circle(3).extrude(20))
    b = b.cut(cq.Workplane("XY", origin=(75, 42, -1)).circle(4).extrude(20))
    cq.exporters.export(b, path)


def channel(path):
    """60 x 60 x 40 channel, walls and floor 5 thick, one O8 drill through both walls at x 25, z 28."""
    import cadquery as cq
    b = cq.Workplane("XY").box(60, 60, 40, centered=False)
    b = b.cut(cq.Workplane("XY", origin=(-1, 5, 5)).box(62, 50, 40, centered=False))
    b = b.cut(cq.Workplane("XZ", origin=(25, 61, 28)).circle(4).extrude(62))
    cq.exporters.export(b, path)


def channel_sheet(count):
    p = Pen()
    fx, fy = 80, 215
    p.view("Front", fx, fy, [[(0, 0), (60, 0), (60, 40), (0, 40), (0, 0)]], [(25, 28, 4)])
    p.leader(fx + 27.83, fy - 30.83, 205, 120, count + "Ø8 THRU")
    p.horiz(fx, fx + 25, fy - 28, 240, "25"), p.horiz(fx, fx + 60, fy, 250, "60")
    p.vert(fy - 28, fy, fx + 25, 60, "28"), p.vert(fy - 40, fy, fx, 50, "40")
    return p.done()


def bushed(path):
    """60 x 40 x 20 block with one O10 through at (25, 18), chamfered 1 x 45 deg at BOTH ends."""
    import cadquery as cq
    b = cq.Workplane("XY").box(60, 40, 20, centered=False)
    b = b.cut(cq.Workplane("XY", origin=(25, 18, -1)).circle(5).extrude(30))
    for z, r0, r1 in ((0, 6, 5), (19, 5, 6)):
        b = b.cut(cq.Workplane("XY", origin=(25, 18, z)).circle(r0).workplane(offset=1).circle(r1).loft(ruled=True))
    cq.exporters.export(b, path)


def bushed_sheet(count):
    p = Pen()
    tx, ty, fx, fy = 80, 130, 80, 215
    p.view("Top", tx, ty, [[(0, 0), (60, 0), (60, 40), (0, 40), (0, 0)]], [(25, 18, 5), (25, 18, 6)])
    p.view("Front", fx, fy, [[(0, 0), (60, 0), (60, 20), (0, 20), (0, 0)]])
    p.leader(tx + 25 + 3.54, ty - 18 - 3.54, 205, 60, "Ø10 THRU")
    p.leader(fx + 30.5, fy - 19.5, 205, 175, count + "1 × 45°")
    p.horiz(tx, tx + 25, ty - 18, 145, "25"), p.vert(ty - 18, ty, tx + 25, 60, "18"), p.vert(ty - 40, ty, tx, 45, "40")
    p.horiz(fx, fx + 60, fy, 230, "60"), p.vert(fy - 20, fy, fx, 60, "20")
    return p.done()


def tapered(path):
    """60 long prism, 20 high: 60 wide at the foot, both walls leaning 10 deg in."""
    import cadquery as cq
    t = 20 * math.tan(math.radians(10))
    b = cq.Workplane("XZ").polyline([(0, 0), (60, 0), (60 - t, 20), (t, 20)]).close().extrude(-40)
    cq.exporters.export(b, path)


def tapered_sheet(count, arc=False):
    p = Pen()
    fx, fy, t = 80, 215, 20 * math.tan(math.radians(10))
    p.view("Front", fx, fy, [[(0, 0), (60, 0), (60 - t, 20), (t, 20), (0, 0)]])
    p.view("Top", fx, 130, [[(0, 0), (60, 0), (60, 40), (0, 40), (0, 0)]])
    if arc:                                       # from the upright through the foot corner to the right-hand wall
        lean = math.radians(10)
        p.ln(fx + 60, fy, fx + 60, fy - 14), p.arrow(fx + 60, fy - 12, .7, 0)
        p.arrow(fx + 60 - 12 * math.sin(lean), fy - 12 * math.cos(lean), -.7, 0), p.text(fx + 72, fy - 12, count + "10°")
    else:
        p.leader(fx + 60 - t / 2, fy - 10, 205, 175, count + "10°")
    p.horiz(fx, fx + 60, fy, 230, "60"), p.vert(fy - 20, fy, fx, 60, "20"), p.vert(90, 130, fx, 45, "40")
    return p.done()


class Pen:
    def __init__(self):
        self.o = ['<rect class="frame" x="20" y="10" width="390" height="277" />']

    def view(self, name, x, y, lines=(), circles=(), marks=()):
        self.o.append('<g class="view" data-projection="%s" transform="translate(%g %g) scale(1 -1) ">' % (name, x, y))
        for ln in lines:
            self.o.append('<polyline points="%s" />' % " ".join("%g,%g" % p for p in ln))
        for c in circles:
            self.o.append('<circle %scx="%g" cy="%g" r="%g" />' % ('class="hidden" ' if len(c) > 3 else "", *c[:3]))
        for m in marks:
            self.o.append('<line class="centerline" x1="%g" y1="%g" x2="%g" y2="%g" />' % m)
        self.o.append("</g>")

    def ln(self, *p, cls="dim-line"):
        self.o.append('<line class="%s" x1="%g" y1="%g" x2="%g" y2="%g" />' % (cls, *p))

    def arrow(self, x, y, dx, dy):
        self.o.append('<polygon class="dim-arrow" points="%g,%g %g,%g %g,%g" />' % (
            x, y, x + 2.6 * dx + .4 * dy, y + 2.6 * dy + .4 * dx, x + 2.6 * dx - .4 * dy, y + 2.6 * dy - .4 * dx))

    def text(self, x, y, s, cls="dim-text dim-text-c", rot=False):
        self.o.append('<text class="%s" x="%g" y="%g"%s>%s</text>' % (
            cls, x, y, ' transform="rotate(-90 %g %g)"' % (x, y) if rot else "", s))

    def horiz(self, x0, x1, yf, yd, s):
        self.ln(x0, yf, x0, yd), self.ln(x1, yf, x1, yd), self.ln(x0, yd, x1, yd)
        self.arrow(x0, yd, 1, 0), self.arrow(x1, yd, -1, 0), self.text((x0 + x1) / 2, yd - 1.4, s)

    def vert(self, y0, y1, xf, xd, s):
        self.ln(xf, y0, xd, y0), self.ln(xf, y1, xd, y1), self.ln(xd, y0, xd, y1)
        self.arrow(xd, y0, 0, 1), self.arrow(xd, y1, 0, -1), self.text(xd - 1.4, (y0 + y1) / 2, s, rot=True)

    def leader(self, x, y, tx, ty, s):
        self.ln(x, y, tx, ty), self.arrow(x, y, .7, -.7), self.text(tx + 28, ty - 1.4, s)

    def ordinate(self, x, yf, yd, s):
        self.ln(x, yf, x, yd), self.ln(x, yd, x, yd + 3), self.text(x + 1.8, yd + 12, s, rot=True)

    def done(self):
        self.o.append('<g class="title-block">')
        for i, w in enumerate(("TITLE", "DRAWING NO.", "DATE", "CREATED BY", "APPROVED BY")):
            self.text(330, 240 + 8 * i, w, "field-label")
        self.o.append('</g><g class="projection-symbol" data-projection="third"></g>')
        return ('<?xml version="1.0" encoding="UTF-8"?>\n<svg xmlns="http://www.w3.org/2000/svg" width="420mm" '
                'height="297mm" viewBox="0 0 420 297">\n<style>%s%s</style>\n%s\n</svg>\n' % (
                    STYLE, MORE, "\n".join(self.o)))


def bracket_sheet(fault=None):
    p = Pen()
    tx, ty, fx, fy = 80, 130, 80, 215
    X, Y = (lambda v: tx + v), (lambda v: ty - v)
    out = [(5, 0), (95, 0), (100, 5), (100, 55), (95, 60), (5, 60), (0, 55), (0, 5), (5, 0)]
    p.view("Top", tx, ty, [out], [(20, 15, 4), (75, 42, 4), (50, 25, 3), (50, 25, 6)])
    p.view("Front", fx, fy, [[(0, 0), (100, 0), (100, 10), (0, 10), (0, 0)]])
    # section on the level line through the counterbored hole
    p.view("Custom", 250, 180, [[(0, 0), (100, 0), (100, 10), (0, 10), (0, 0)], [(47, 0), (47, 6), (44, 6), (44, 10)],
                                [(53, 0), (53, 6), (56, 6), (56, 10)]])
    p.text(250, 165, "SECTION A-A (1:1)", "label")
    p.ln(X(-6), Y(25), X(-12), Y(25), cls="cutting-plane"), p.ln(X(106), Y(25), X(112), Y(25), cls="cutting-plane")
    p.text(X(-16), Y(25) + 2, "A", "cutting-plane-label"), p.text(X(116), Y(25) + 2, "A", "cutting-plane-label")
    p.vert(170, 174, 250 + 44, 240, {"wrong section depth": "4.3"}.get(fault, "4"))
    if fault != "chamfer left out":
        p.leader(X(97.5), Y(57.5), 205, 40, "4× ∠ 45°" if fault == "chamfer without a size" else
                 "6× 5 × 45°" if fault == "too many chamfers" else "4× 5 × 45°")
    p.leader(X(50 + 2.12), Y(25 + 2.12), 205, 60, "Ø6 THRU")
    p.leader(X(50 + 4.24), Y(25 + 4.24), 205, 50, "Ø12")
    p.vert(Y(60), Y(0), X(0), 38, "60"), p.vert(Y(25), Y(0), X(50), 50, "25")
    p.vert(fy - 10, fy, fx, 70, "10")
    p.ordinate(X(0), fy + 1, 222, "0"), p.ordinate(X(100), fy + 1, 222, "100.4" if fault == "wrong ordinate" else "100")
    p.horiz(X(0), X(50), Y(25), 155, "50")
    p.ln(X(-3), Y(0), X(3), Y(0), cls="datum-marker"), p.ln(X(0), Y(-3), X(0), Y(3), cls="datum-marker")
    p.text(X(-14), Y(-9), "0,0", "datum-marker-label")
    p.text(X(20), Y(15) + 1.7, "A1", "hole-tag"), p.text(X(75), Y(42) + 1.7, "A2", "hole-tag")
    cols = (225, 245, 265, 285, 305)
    for i, row in enumerate([("TAG", "X", "Y", "Ø", "DEPTH")] + [
            (t, "%g" % x, "%g" % (y + (0.6 if fault == "wrong table position" and t == "A2" else 0)), "Ø%g" % d, z)
            for t, (x, y, d, z) in TABLE.items() if not (fault == "table row left out" and t == "A1")]):
        for c, w in zip(cols, row):
            p.text(c, 215 + 9 * i, w, "hole-table-text")
    return p.done()


def ring_sheet(fault=None):
    p = Pen()
    cx, cy = 150, 90
    p.view("Top", cx, cy, [], [(0, 0, 40), (0, 0, 15), (30, 0, 3), (0, 30, 3), (-30, 0, 3), (0, -30, 3)],
           [(-44, 0, 44, 0), (0, -44, 0, 44)])
    p.view("Front", cx, 200, [[(-40, 0), (40, 0), (40, 10), (-40, 10), (-40, 0)]])
    p.vert(190, 200, cx - 40, 100, "10")
    p.leader(cx + 40 * math.cos(1), cy - 40 * math.sin(1), 215, 40, "Ø80")
    p.leader(cx + 10.6, cy - 10.6, 215, 55, "Ø30 THRU")
    p.leader(cx + 32.1, cy - 2.1, 215, 70, "4× Ø6 THRU EQ SP")
    if fault != "bolt circle left out":
        p.vert(cy - 30, cy + 30, cx, 95, "Ø%s PCD" % ("61" if fault == "wrong bolt circle" else "60"))
    return p.done()


def sided_sheet(fault=None):
    """Every value is true on the faulty sheets too: only the side the top view shows is wrong."""
    p = Pen()
    m = (lambda x: 100 - x) if fault == "mirrored view" else (lambda x: x)
    tx, ty, fx, fy = 80, 130, 80, 215
    X, Y = (lambda v: tx + m(v)), (lambda v: ty - v)
    blind = (m(30), 20, 3) + ((True,) if fault == "drawn from behind" else ())
    p.view("Top", tx, ty, [[(0, 0), (100, 0), (100, 60), (0, 60), (0, 0)]], [blind, (m(75), 42, 4)])
    p.view("Front", fx, fy, [[(0, 0), (100, 0), (100, 10), (0, 10), (0, 0)]])
    p.leader(X(30) + 2.12, Y(22.12), 205, 60, "Ø6 ↧ 5"), p.leader(X(75) + 2.83, Y(44.83), 205, 45, "Ø8 THRU")
    p.horiz(*sorted((X(0), X(30))), Y(20), 145, "30"), p.horiz(*sorted((X(0), X(75))), Y(42), 155, "75")
    p.vert(Y(20), Y(0), X(30), 60, "20"), p.vert(Y(42), Y(0), X(75), 50, "42"), p.vert(Y(60), Y(0), tx, 38, "60")
    p.horiz(fx, fx + 100, fy, 230, "100"), p.vert(fy - 10, fy, fx, 70, "10")
    return p.done()


OWNER = {"too many chamfers": "G2", "chamfer left out": "G4", "chamfer without a size": "G4", "wrong table position": "G2",
         "wrong ordinate": "G2", "wrong section depth": "G2"}
RING = {"bolt circle left out": "G4", "wrong bolt circle": "G2"}
