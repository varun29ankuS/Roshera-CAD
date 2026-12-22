"""Hand-made sheets of one hand-made part, in the same SVG classes our sheets use, so the real reader is tested too.
`sheet(fault)` returns the SVG text: `None` is the clean sheet, anything else plants exactly one known fault."""

STYLE = """
.sheet { fill: white; } .frame { fill: none; stroke: #111; stroke-width: 0.50; }
.view polyline { fill: none; stroke: #111; stroke-width: 0.50; }
.view polyline.hidden { fill: none; stroke: #111; stroke-width: 0.25; stroke-dasharray: 4 2; }
.centerline { stroke: #111; stroke-width: 0.18; }
.label { font: 5.0px sans-serif; } .dim-line { stroke: #111; stroke-width: 0.18; }
.dim-text { font: 5.0px sans-serif; fill: #111; } .dim-text-c { text-anchor: middle; }
.small { font: 3.0px sans-serif; } .field-label { font: 5.0px sans-serif; } .notes-strip { font: 5.0px sans-serif; }
"""
HOLES = [(20, 15), (80, 15), (20, 45), (80, 45)]


def part(path):
    """100 x 60 x 10 plate: 4 x O8 through at 60 x 30, one O6 through at (50, 30), one O12 blind 6 deep at (50, 45)."""
    import cadquery as cq
    b = cq.Workplane("XY").box(100, 60, 10, centered=False)
    b = b.faces(">Z").workplane(origin=(0, 0, 10)).pushPoints(HOLES).hole(8)
    b = b.faces(">Z").workplane(origin=(0, 0, 10)).pushPoints([(50, 30)]).hole(6)
    b = b.cut(cq.Workplane("XY", origin=(50, 45, 4)).circle(6).extrude(10))
    cq.exporters.export(b, path)


def sheet(fault=None):
    o = []
    fx, fy = 80, 210            # front view: part (0, z=0)
    tx, ty = 80, 150            # top view: part (0, 0)

    def view(name, x, y, lines, circles=(), marks=()):
        o.append('<g class="view" data-projection="%s" transform="translate(%g %g) scale(1 -1) ">' % (name, x, y))
        for ln, h in lines:
            o.append('<polyline %spoints="%s" />' % ('class="hidden" ' if h else "", " ".join("%g,%g" % p for p in ln)))
        for c in circles:
            o.append('<circle cx="%g" cy="%g" r="%g" />' % c)
        for m in marks:
            o.append('<line class="centerline" x1="%g" y1="%g" x2="%g" y2="%g" />' % m)
        o.append("</g>")

    def rect(w, h):
        return ([(0, 0), (w, 0), (w, h), (0, h), (0, 0)], False)

    def ln(*p):
        o.append('<line class="dim-line" x1="%g" y1="%g" x2="%g" y2="%g" />' % p)

    def arrow(x, y, dx, dy):
        o.append('<polygon class="dim-arrow" points="%g,%g %g,%g %g,%g" />' % (
            x, y, x + 2.6 * dx + .4 * dy, y + 2.6 * dy + .4 * dx, x + 2.6 * dx - .4 * dy, y + 2.6 * dy - .4 * dx))

    def text(x, y, s, cls="dim-text dim-text-c", rot=False):
        o.append('<text class="%s" x="%g" y="%g"%s>%s</text>' % (
            cls, x, y, ' transform="rotate(-90 %g %g)"' % (x, y) if rot else "", s))

    def horiz(x0, x1, yf, yd, s, cls="dim-text dim-text-c"):
        ln(x0, yf, x0, yd + 1.5), ln(x1, yf, x1, yd + 1.5), ln(x0, yd, x1, yd)
        arrow(x0, yd, 1, 0), arrow(x1, yd, -1, 0)
        text((x0 + x1) / 2, yd - 1.4, s, cls)

    def vert(y0, y1, xf, xd, s):
        ln(xf, y0, xd - 1.5, y0), ln(xf, y1, xd - 1.5, y1), ln(xd, y0, xd, y1)
        arrow(xd, y0, 0, 1), arrow(xd, y1, 0, -1)
        text(xd - 1.4, (y0 + y1) / 2, s, rot=True)

    def leader(x, y, tx_, ty_, s):
        ln(x, y, tx_, ty_), arrow(x, y, .7, -.7)
        text(tx_ + 22, ty_ - 1.4, s)

    o.append('<rect class="frame" x="20" y="10" width="390" height="277" />')
    hid = [([(44, 10), (44, 4), (56, 4), (56, 10)], True)]
    view("Front", fx, fy, [rect(100, 10)] + hid)
    view("Top", tx, ty, [rect(100, 60)], [(x, y, 4) for x, y in HOLES] + [(50, 30, 3), (50, 45, 6)])
    if fault == "needless view":
        view("Right", 300, fy, [rect(60, 10)])
    Y = lambda v: ty - v
    horiz(tx, tx + 100, Y(0), 185, "100")
    if fault != "unlocated pattern":
        horiz(tx, tx + 20, Y(15), 160, "20")
        vert(Y(15), Y(0), tx + 20, 70, "15")
    horiz(tx + 20, tx + 80, Y(15), 169, {"wrong value": "60.2", "invented tolerance": "60 ±0.1"}.get(fault, "60"),
          "dim-text dim-text-c small" if fault == "small text" else "dim-text dim-text-c")
    horiz(tx, tx + 50, Y(30), 78, "50")
    vert(Y(45), Y(15), tx + 20, 62, "30")
    vert(Y(30), Y(0), tx + 50, 195, "30")
    vert(Y(60), Y(0), tx, 46, "60")
    vert(fy - 10, fy, fx, 70, "10")
    if fault == "located twice":
        horiz(tx + 80, tx + 100, Y(15), 160, "20")
    if fault == "unreadable value":
        horiz(tx + 33, tx + 100, Y(0), 193, "67")
    leader(tx + 82.8, Y(47.8), 205, 78, {"count not said": "Ø8 THRU"}.get(fault, "4× Ø8 THRU"))
    if fault != "missing hole":
        leader(tx + 52.1, Y(32.1), 205, 100, "Ø6 THRU")
    leader(tx + 54.2, Y(49.2), 205, 66, "Ø12" if fault == "depth on hidden lines" else "Ø12 ↧ 6")
    if fault == "depth on hidden lines":
        vert(fy - 10, fy - 4, fx + 44, 120, "6")
    if fault == "overlapping text":
        text(207, 100, "SEE NOTE 1", "label")
    text(tx, fy + 10, "FRONT (1:1)", "label")
    text(tx + 105, 175, "TOP (1:1)", "label")
    o.append('<g class="title-block">')
    for i, w in enumerate(("TITLE", "DRAWING NO.", "DATE", "CREATED BY", "APPROVED BY")):
        text(300, 240 + 8 * i, w, "field-label")
    o.append("</g>")
    if fault == "invented general tolerance":
        text(25, 280, "GENERAL TOLERANCES: ISO 2768-m.", "notes-strip")
    o.append('<g class="projection-symbol" data-projection="%s"></g>' % (
        "first" if fault == "wrong projection symbol" else "third"))
    return ('<?xml version="1.0" encoding="UTF-8"?>\n<svg xmlns="http://www.w3.org/2000/svg" width="420mm" '
            'height="297mm" viewBox="0 0 420 297">\n<style>%s</style>\n%s\n</svg>\n' % (STYLE, "\n".join(o)))


# fault -> the one row that must fail
OWNER = {"wrong value": "G2", "missing hole": "G3", "unlocated pattern": "G4", "located twice": "S2",
         "needless view": "S3", "depth on hidden lines": "S4", "overlapping text": "S5", "small text": "S6",
         "count not said": "S7", "invented tolerance": "S9", "invented general tolerance": "S9",
         "wrong projection symbol": "S10"}
