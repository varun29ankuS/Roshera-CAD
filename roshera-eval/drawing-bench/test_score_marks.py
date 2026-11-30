#!/usr/bin/env python3
"""Tests of score_marks.py's face matching. Run: python -I test_score_marks.py

Each case is a way value matching (score.py) credits or loses a reference
dimension wrongly, written as a sheet that scores well by value and must not
by face, or the other way round. The part is a block with planes square to X
at 0, 20, 60 and 80, planes square to Z at 0 and 20, and a hole on Z whose
axis sits at X=40 -- so 20 is the distance of three different X pairs, and
the Z pair 0-20 has the same value as the X pair 0-20.
"""
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from score_marks import MarkError, instances, score_part  # noqa: E402


def plane(i, k, at):
    n = [0.0, 0.0, 0.0]
    n[k] = 1.0
    p = [0.0, 0.0, 0.0]
    p[k] = at
    return {"index": i, "kind": "Plane", "normal": n, "point": p}


def hole(i, along, centre, r):
    a = [0.0, 0.0, 0.0]
    a[along] = 1.0
    return {"index": i, "kind": "Cylinder", "axis": a, "centre": centre, "radius": r}


# faces 0..3: X planes at 0, 20, 60, 80; 4, 5: Z planes at 0, 20; 6: hole on Z at X=40
FACES = [plane(0, 0, 0.0), plane(1, 0, 20.0), plane(2, 0, 60.0), plane(3, 0, 80.0),
         plane(4, 2, 0.0), plane(5, 2, 20.0), hole(6, 2, [40.0, 10.0, 0.0], 5.0)]


def station(offset, faces):
    return {"offset": offset, "faces": set(faces), "kinds": {"plane"}, "synthetic": False}


def graph(edges_x=(), edges_z=(), per_dim=None, comp_x=None):
    """A station graph as station_graph.analyse returns it: stations per axis
    and the edges our sheet's dimensions resolved to."""
    sx = [station(0.0, [0]), station(20.0, [1]), station(40.0, [6]), station(60.0, [2]), station(80.0, [3])]
    sy = [station(10.0, [6])]
    sz = [station(0.0, [4]), station(20.0, [5])]
    return {
        "stations": {0: sx, 1: sy, 2: sz},
        "edges": {0: list(edges_x), 1: [], 2: list(edges_z)},
        "per_dim": per_dim or {},
        "axes": [{"axis": "X", "comp_of": comp_x or list(range(len(sx)))},
                 {"axis": "Y", "comp_of": [0]},
                 {"axis": "Z", "comp_of": list(range(len(sz)))}],
    }


def dims_doc(*dims):
    """dims.json: every dimension placed, all in one view."""
    ds = [{"id": i, "kind": k, "label": lab, "a": [0, 0], "b": [0, 0], "faces": []} for i, k, lab in dims]
    return {"placed": [{"id": d["id"]} for d in ds], "views": [{"name": "FRONT", "dimensions": ds}]}


def summary(*dims):
    return {"stage": "done", "sheet": {"inked": [{"kind": k, "value": float(lab), "label": lab} for _, k, lab in dims],
                                       "hole_table": [], "views": [], "has_section": False}, "quality": {"errors": 0}}


def ref(*values, counts=None):
    counts = counts or {}
    return {"dims": [{"kind": "linear", "value": v, "count": counts.get(i, 1)} for i, v in enumerate(values)]}


def mark(i, value, axis, a, b, conf="sure", **extra):
    return {"ref_index": i, "value": value, "axis": axis, "ends": [a, b], "confidence": conf, "why": "test", **extra}


def run(res, marks, dims, refs):
    return score_part(res, FACES, refs, {"marks": marks}, summary(*dims), dims_doc(*dims))


class FaceMatching(unittest.TestCase):
    def test_the_right_value_between_the_wrong_stations_is_not_found(self):
        # The reference 20 is the X step 0-20; the sheet inks a 20 between
        # 60 and 80. Value matching credits it; face matching must not.
        dims = [("d0", "length", "20")]
        res = graph(edges_x=[(3, 4, "d0", "length")], per_dim={"d0": ("FRONT", 0, (3, 4), "own faces")})
        r = run(res, [mark(0, 20.0, "X", {"plane": [0]}, {"plane": [1]})], dims, ref(20.0))
        self.assertEqual(r["marks"][0]["value"], "found")
        self.assertFalse(r["marks"][0]["face_found"])
        self.assertEqual(r["marks"][0]["cross"], "value found, by a dimension between other stations")
        self.assertEqual(r["sets"]["sure"]["face_found"], 0)
        self.assertEqual(r["sets"]["sure"]["value_found"], 1)

    def test_the_same_stations_are_found_whatever_else_shares_the_value(self):
        dims = [("d0", "length", "20"), ("d1", "position", "20")]
        res = graph(edges_x=[(3, 4, "d0", "length"), (0, 1, "d1", "position")],
                    per_dim={"d0": ("FRONT", 0, (3, 4), "own faces"), "d1": ("FRONT", 0, (0, 1), "own faces")})
        r = run(res, [mark(0, 20.0, "X", {"plane": [0]}, {"plane": [1]})], dims, ref(20.0))
        self.assertTrue(r["marks"][0]["face_found"])
        self.assertEqual(r["marks"][0]["instances"][0]["joined_by"], ["d1"])
        self.assertEqual(r["marks"][0]["cross"], "both found")

    def test_the_same_value_on_another_axis_is_not_found(self):
        # Z 0-20 is drawn; the reference is X 0-20.
        dims = [("d0", "length", "20")]
        res = graph(edges_z=[(0, 1, "d0", "length")], per_dim={"d0": ("FRONT", 2, (0, 1), "own faces")})
        r = run(res, [mark(0, 20.0, "X", {"plane": [0]}, {"plane": [1]})], dims, ref(20.0))
        self.assertFalse(r["marks"][0]["face_found"])

    def test_an_axis_end_is_the_station_of_the_hole_axis(self):
        dims = [("d0", "position", "40")]
        res = graph(edges_x=[(0, 2, "d0", "position")], per_dim={"d0": ("FRONT", 0, (0, 2), "from a box end")})
        r = run(res, [mark(0, 40.0, "X", {"plane": [0]}, {"axis_of": [6]})], dims, ref(40.0))
        self.assertTrue(r["marks"][0]["face_found"])

    def test_a_pair_joined_only_through_a_chain_is_derivable_not_found(self):
        # 0-20 and 20-40 are drawn: 0-40 follows, but no dimension states it.
        dims = [("d0", "length", "20"), ("d1", "position", "20")]
        res = graph(edges_x=[(0, 1, "d0", "length"), (1, 2, "d1", "position")],
                    per_dim={"d0": ("FRONT", 0, (0, 1), "own faces"), "d1": ("FRONT", 0, (1, 2), "own faces")},
                    comp_x=[0, 0, 0, 3, 4])
        r = run(res, [mark(0, 40.0, "X", {"plane": [0]}, {"axis_of": [6]})], dims, ref(40.0))
        self.assertFalse(r["marks"][0]["face_found"])
        self.assertTrue(r["marks"][0]["instances"][0]["derivable"])

    def test_structure_and_tables_are_not_linear_dimensions(self):
        # A hole-table row and a tangent tie join the pair, but no linear
        # dimension is inked between them: reported, never counted as found.
        res = graph(edges_x=[(0, 2, "hole A1", "hole_table"), (0, 2, "diameter of face 6", "tangent")])
        r = run(res, [mark(0, 40.0, "X", {"plane": [0]}, {"axis_of": [6]})], [], ref(40.0))
        self.assertFalse(r["marks"][0]["face_found"])
        self.assertEqual(r["marks"][0]["instances"][0]["hole_table_by"], ["hole A1"])

    def test_every_instance_up_to_the_count_must_be_joined(self):
        # Reference "20, count 2": the X step 0-20 and the Z height 0-20.
        m = mark(0, 20.0, "X", {"plane": [0]}, {"plane": [1]},
                 also=[{"axis": "Z", "ends": [{"plane": [4]}, {"plane": [5]}], "confidence": "sure", "why": "t"}])
        dims = [("d0", "length", "20")]
        one = graph(edges_x=[(0, 1, "d0", "length")], per_dim={"d0": ("FRONT", 0, (0, 1), "own faces")})
        r = run(one, [m], dims, ref(20.0, counts={0: 2}))
        self.assertFalse(r["marks"][0]["face_found"], "one of two instances is not enough")
        dims2 = dims + [("d1", "length", "20")]
        both = graph(edges_x=[(0, 1, "d0", "length")], edges_z=[(0, 1, "d1", "length")],
                     per_dim={"d0": ("FRONT", 0, (0, 1), "own faces"), "d1": ("FRONT", 2, (0, 1), "own faces")})
        r = run(both, [m], dims2, ref(20.0, counts={0: 2}))
        self.assertTrue(r["marks"][0]["face_found"])
        # count 1 with two marked instances: either one will do (as score.py)
        r = run(one, [m], dims, ref(20.0))
        self.assertTrue(r["marks"][0]["face_found"])

    def test_a_count_beyond_the_marked_pairs_is_a_shortfall_not_a_miss(self):
        # Reference "12, count 2" whose two drawn instances measure one
        # station pair (110's bosses): one dimension on that pair is found,
        # and the count the marks cannot place is reported.
        dims = [("d0", "length", "20")]
        res = graph(edges_x=[(0, 1, "d0", "length")], per_dim={"d0": ("FRONT", 0, (0, 1), "own faces")})
        r = run(res, [mark(0, 20.0, "X", {"plane": [0]}, {"plane": [1]})], dims, ref(20.0, counts={0: 2}))
        self.assertTrue(r["marks"][0]["face_found"])
        self.assertEqual(r["marks"][0]["count_shortfall"], 1)
        self.assertEqual(r["marks"][0]["value"], "missing", "score.py wants two inked 20s")
        self.assertEqual(r["marks"][0]["cross"], "face found, value missed")

    def test_an_end_our_graph_has_no_station_for_is_named_not_an_error(self):
        # The X=60 plane is a blend's neighbour our sheet never locates: no
        # station. The mark is scored, not found, and says why.
        res = graph()
        res["stations"][0] = [s for s in res["stations"][0] if s["offset"] != 60.0]
        res["axes"][0]["comp_of"] = list(range(len(res["stations"][0])))
        r = run(res, [mark(0, 60.0, "X", {"plane": [0]}, {"plane": [2]})], [], ref(60.0))
        self.assertFalse(r["marks"][0]["face_found"])
        self.assertIn("no station of our graph at X=[60.0]", r["marks"][0]["instances"][0]["why"])

    def test_a_dimension_drawn_on_the_pair_counts_where_the_graph_misread_it(self):
        # 110's "12": drawn exactly from Z=0 to Z=12, but the graph resolved
        # it to another pair. Its drawn ends and its value say which pair it
        # is; that is reported as its own kind of evidence.
        dims = [("d0", "length", "20")]
        res = graph(edges_x=[(3, 4, "d0", "length")], per_dim={"d0": ("FRONT", 0, (3, 4), "from another station")})
        m = mark(0, 20.0, "X", {"plane": [0]}, {"plane": [1]})
        r = score_part(res, FACES, ref(20.0), {"marks": [m]}, summary(*dims), dims_doc(*dims),
                       drawn={"d0": (0, 20.0, 0.0, 20.0)})
        self.assertTrue(r["marks"][0]["face_found"])
        self.assertEqual(r["marks"][0]["instances"][0]["drawn_by"], ["d0"])
        self.assertEqual(r["sets"]["sure"]["face_found_graph"], 0)
        self.assertEqual(r["sets"]["sure"]["face_found"], 1)

    def test_drawn_ends_count_only_on_the_pair_and_at_its_value(self):
        m = mark(0, 20.0, "X", {"plane": [0]}, {"plane": [1]})
        for why, drawn in (("drawn 2 mm off the plane", {"d0": (0, 20.0, -2.0, 20.0)}),
                           ("another value between the same lines", {"d0": (0, 20.0, 0.0, 22.0)}),
                           ("the pair on another axis", {"d0": (2, 20.0, 0.0, 20.0)})):
            dims = [("d0", "length", "20")]
            r = score_part(graph(), FACES, ref(20.0), {"marks": [m]}, summary(*dims), dims_doc(*dims), drawn=drawn)
            self.assertFalse(r["marks"][0]["face_found"], why)

    def test_a_pitch_is_read_centre_to_centre_not_tangent_to_tangent(self):
        # drawfix-all 110 TOP: the prototype's fit is shifted by the hole
        # radius, which puts a centre-to-centre pitch on the holes' tangent
        # lines -- the same faces, so the fit's own votes cannot tell. A
        # standard view is read through the kernel's projection instead.
        import score_marks
        st = {0: [station(-7.75, [10]), station(0.0, [10]), station(7.75, [10]),
                  station(227.25, [99]), station(235.0, [99]), station(242.75, [99])],
              1: [station(0.0, [10, 99])], 2: [station(0.0, [4])]}
        doc = {"placed": [{"id": "p"}], "views": [{"name": "TOP", "dimensions": [
            {"id": "p", "kind": "pitch", "label": "235", "a": [0.0, 0.0], "b": [235.0, 0.0], "faces": [10, 99]}]}]}
        shifted = {0: (0, 1, -7.75)}
        real_fit = score_marks.sg.fit_view
        score_marks.sg.fit_view = lambda ds, stations, box=None: shifted
        try:
            maps = score_marks.view_mappings(doc, {"stations": st}, FACES, [[0, 0, 0], [1, 1, 1]])
        finally:
            score_marks.sg.fit_view = real_fit
        self.assertEqual(maps["TOP"]["map"][0], (0, 1, 0.0))
        self.assertEqual(score_marks.drawn_ends(doc, maps)["p"], (0, 0.0, 235.0, 235.0))

    def test_a_right_view_reads_its_horizontal_along_minus_y(self):
        # The kernel's RIGHT projection is u = -Y, v = +Z (projection.rs);
        # 107/130 RIGHT read the other way round would put every drawn end
        # on the mirror station.
        import score_marks
        st = {0: [station(0.0, [0])], 1: [station(10.0, [1]), station(30.0, [2])], 2: [station(0.0, [4])]}
        doc = {"placed": [{"id": "q"}], "views": [{"name": "RIGHT", "dimensions": [
            {"id": "q", "kind": "length", "label": "20", "a": [-10.0, 5.0], "b": [-30.0, 5.0], "faces": [1, 2]}]}]}
        maps = score_marks.view_mappings(doc, {"stations": st}, FACES, [[0, 0, 0], [1, 1, 1]])
        self.assertEqual(maps["RIGHT"]["map"][0], (1, -1, 0.0))

    def test_a_hole_table_row_states_the_hole_axis_from_its_box_corner(self):
        # 130's row "B1 Ø6.3 x 40.2" states X=0 (box end) to the hole axis at
        # 40.2: reported as a table statement, never as a dimension. A row
        # whose number is the TANGENT line (37.05) states nothing here.
        from score_marks import hole_rows_stating
        box = [[0.0, 0.0, 0.0], [80.0, 20.0, 20.0]]
        row = {"tag": "B1", "diameter_mm": 10.0, "x": "40", "y": "10"}
        self.assertEqual(hole_rows_stating([row], FACES, box, 0, 0.0, 40.0), ["B1"])
        self.assertEqual(hole_rows_stating([row], FACES, box, 0, 40.0, 80.0), ["B1"], "from the max corner too")
        self.assertEqual(hole_rows_stating([{**row, "x": "35"}], FACES, box, 0, 0.0, 40.0), [])
        self.assertEqual(hole_rows_stating([{**row, "diameter_mm": 12.0}], FACES, box, 0, 0.0, 40.0), [],
                         "a row of another diameter is another hole")
        self.assertEqual(hole_rows_stating([row], FACES, box, 0, 20.0, 60.0), [], "neither end a box end")

    def test_unmarkable_and_ambiguous_marks_are_counted_never_dropped(self):
        marks = [mark(0, 20.0, "X", {"plane": [0]}, {"plane": [1]}),
                 mark(1, 60.0, "X", {"plane": [0]}, {"plane": [2]}, conf="likely"),
                 {"ref_index": 2, "value": 13.0, "axis": None, "ends": None, "confidence": "unmarkable", "why": "t"},
                 {"ref_index": 3, "value": 20.0, "axis": None, "ends": None, "confidence": "ambiguous", "why": "t",
                  "candidates": [[{"plane": [0]}, {"plane": [1]}], [{"plane": [2]}, {"plane": [3]}]],
                  "candidate_axes": ["X", "X"]}]
        dims = [("d0", "length", "20")]
        res = graph(edges_x=[(3, 4, "d0", "length")], per_dim={"d0": ("FRONT", 0, (3, 4), "own faces")})
        r = run(res, marks, dims, ref(20.0, 60.0, 13.0, 20.0))
        self.assertEqual(r["counts"], {"sure": 1, "likely": 1, "unmarkable": 1, "ambiguous": 1})
        self.assertEqual(r["sets"]["sure"]["n"], 1)
        self.assertEqual(r["sets"]["sure+likely"]["n"], 2)
        self.assertEqual([a["ref_index"] for a in r["ambiguous"]], [3])
        self.assertEqual(r["ambiguous"][0]["candidate_joined"], [False, True])
        self.assertEqual([u["ref_index"] for u in r["unmarkable"]], [2])
        self.assertEqual(r["sets"]["sure"]["n"] + r["sets"]["sure+likely"]["n"] - r["sets"]["sure"]["n"]
                         + len(r["ambiguous"]) + len(r["unmarkable"]), len(marks))

    def test_a_mark_whose_face_is_not_square_to_its_axis_is_refused(self):
        with self.assertRaises(MarkError):
            instances(mark(0, 20.0, "Z", {"plane": [0]}, {"plane": [1]}), FACES)
        with self.assertRaises(MarkError):
            instances(mark(0, 20.0, "Z", {"plane": [4]}, {"axis_of": [6]}), FACES)  # hole axis IS along Z

    def test_a_mark_whose_faces_disagree_on_the_station_is_refused(self):
        with self.assertRaises(MarkError):
            instances(mark(0, 20.0, "X", {"plane": [0, 1]}, {"plane": [2]}), FACES)


if __name__ == "__main__":
    unittest.main()
