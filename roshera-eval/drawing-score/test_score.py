"""The scorer is proved on sheets with one known fault each before any score is trusted.  python -m pytest -q"""
import hashlib
import os

import pytest

import faults
import guard
import score
import svg
import truth
from sheet import parse_text

FILES = {"svg": True, "pdf": True, "dxf": True}


@pytest.fixture(scope="session")
def plate(tmp_path_factory):
    p = str(tmp_path_factory.mktemp("part") / "plate.step")
    faults.part(p)
    return truth.read(p)


def run(plate, tmp, fault=None, text=None, files=FILES, human=None):
    d = tmp / (fault or "clean").replace(" ", "_")
    d.mkdir(exist_ok=True)
    f = d / "ours.svg"
    f.write_text(text or faults.sheet(fault), encoding="utf-8")
    return score.score(plate, svg.read(str(f)), human, 1.0, files)


def failed(r):
    """Rows that fail on their own account; S1 is derived from G3 and G4."""
    return sorted(k for k, v in r["rows"].items() if v["status"] == "fail" and not v.get("derived"))


def test_truth_of_the_plate(plate):
    assert plate["solids"] == 1 and len(plate["holes"]) == 6 and not plate["unread"]
    blind = [h for h in plate["holes"] if not h["thru"]]
    assert len(blind) == 1 and blind[0]["open"] == [1] and abs(blind[0]["steps"][0]["r"] - 6) < 1e-9


def test_clean_sheet_passes_every_row(plate, tmp_path):
    r = run(plate, tmp_path)
    assert failed(r) == [], score.show(r)
    for k in ("G1", "G2", "G3", "G4", "S1", "S2", "S3", "S4", "S5", "S6", "S7", "S9", "S10"):
        assert r["rows"][k]["status"] == "pass", (k, score.show(r))
    assert r["rows"]["S11"]["status"] == "not measured"


@pytest.mark.parametrize("fault", sorted(faults.OWNER))
def test_one_fault_fails_only_its_own_row(plate, tmp_path, fault):
    r = run(plate, tmp_path, fault)
    assert failed(r) == [faults.OWNER[fault]], score.show(r)


@pytest.mark.parametrize("fault", ["missing hole", "unlocated pattern"])
def test_nothing_missing_follows_the_gates(plate, tmp_path, fault):
    assert run(plate, tmp_path, fault)["rows"]["S1"]["status"] == "fail"


def test_what_cannot_be_read_is_not_a_pass(plate, tmp_path):
    r = run(plate, tmp_path, "unreadable value")
    assert r["rows"]["G2"]["status"] == "not measured" and r["rows"]["G4"]["status"] == "not measured"


def test_a_missing_export_fails_only_g1(plate, tmp_path):
    assert failed(run(plate, tmp_path, files=dict(FILES, dxf=False))) == ["G1"]


def test_symmetry_counts_only_about_a_drawn_centreline(plate, tmp_path):
    t = faults.sheet("unlocated pattern")
    # the pattern is centred on X=50 and Y=30: draw both centrelines through the plate
    lines = ('<line class="centerline" x1="50" y1="-3" x2="50" y2="63" />'
             '<line class="centerline" x1="-3" y1="30" x2="103" y2="30" />')
    i = t.index("</g>", t.index('data-projection="Top"'))
    assert failed(run(plate, tmp_path, text=t[:i] + lines + t[i:])) == []
    r = run(plate, tmp_path, "unlocated pattern")
    assert r["rows"]["G4"]["would_pass_if_centred"] == 5       # the four, and the O12 on their line


HUMAN = """id plate
paper A4
view V1 ortho 100 100 1100 700 +X +Y
view V2 ortho 100 800 1100 900 +X -Z
h V1 100 100 1100
h V1 20 100 300
h V1 60 300 900
h V1 50 100 600
v V1 15 550 700
v V1 30 250 550
v V1 30 400 700
v V1 60 100 700
v V2 10 800 900
d V1 8 900 250 n=4 thru
d V1 6 600 400 thru
d V1 12 600 250 depth=6
"""


def human(tmp, text):
    f = tmp / "plate.txt"
    f.write_text(text, encoding="utf-8")
    return parse_text(str(f))


def test_human_path_clean_and_one_wrong_value(plate, tmp_path):
    assert failed(score.score(plate, human(tmp_path, HUMAN))) == []
    r = score.score(plate, human(tmp_path, HUMAN.replace("h V1 60 300", "h V1 60.2 300")))
    assert failed(r) == ["G2"], score.show(r)


def test_pixels_read_a_little_off_still_bind(plate, tmp_path):
    t = HUMAN.replace("h V1 60 300 900", "h V1 60 305 894").replace("d V1 8 900 250", "d V1 8 906 245")
    assert failed(score.score(plate, human(tmp_path, t))) == []


def test_frames_must_be_valid(plate, tmp_path):
    ok = HUMAN + "datum A bottom face\nfcf parallelism 0.03 A\n"
    assert failed(score.score(plate, human(tmp_path, ok))) == []
    assert failed(score.score(plate, human(tmp_path, HUMAN + "fcf parallelism 0.03 B\n"))) == ["S8"]


def test_human_unreadable_and_paper(plate, tmp_path):
    r = score.score(plate, human(tmp_path, HUMAN + "unreadable a number beside the boss\n"))
    assert r["rows"]["G2"]["status"] == "not measured"
    assert r["rows"]["S6"]["status"] == "not measured" and r["rows"]["G1"]["status"] == "not applicable"


def test_agreement_names_what_the_human_sheet_has_alone(plate, tmp_path):
    h = human(tmp_path, HUMAN)
    assert run(plate, tmp_path, human=h)["rows"]["S11"]["status"] == "pass"
    r = run(plate, tmp_path, "unlocated pattern", human=h)
    assert r["rows"]["S11"]["status"] == "fail" and "the human sheet gives 20, ours does not" in r["rows"]["S11"]["findings"]


def test_held_out_is_refused_by_name_and_by_content(plate, tmp_path, monkeypatch):
    held = guard.split()["held_out"][0]
    with pytest.raises(guard.HeldOut):
        guard.allow(part_id=held)
    f = tmp_path / "innocent.step"
    f.write_bytes(b"pretend")
    monkeypatch.setattr(guard, "_hashes", lambda: {hashlib.sha256(b"pretend").hexdigest(): held})
    with pytest.raises(guard.HeldOut):
        truth.read(str(f))
    with pytest.raises(guard.HeldOut):
        score.run(str(f), "x.svg")
    guard.allow(part_id=held, step=str(f), final=True)


def test_no_work_part_is_refused():
    for p in guard.split()["work"]:
        guard.allow(part_id=p)
    assert os.path.isfile(os.path.join(guard.DATA, "SPLIT.json"))


@pytest.fixture(scope="session")
def more(tmp_path_factory):
    import faults2
    d = tmp_path_factory.mktemp("more")
    faults2.bracket(str(d / "b.step"))
    faults2.ring(str(d / "r.step"))
    return truth.read(str(d / "b.step")), truth.read(str(d / "r.step"))


# S5 is proved on the first plate; these hand-made sheets are crowded on purpose and are judged on the other rows
def failed2(r):
    return [k for k in failed(r) if k != "S5"]


@pytest.mark.parametrize("fault", [None, "chamfer left out", "too many chamfers", "chamfer without a size", "wrong table position",
                                   "table row left out", "wrong ordinate", "wrong section depth"])
def test_chamfer_table_ordinate_section(more, tmp_path, fault):
    import faults2
    r = run(more[0], tmp_path, text=faults2.bracket_sheet(fault))
    # a table row carries a size AND a place, so leaving one out loses both: the only fault here with two owners
    want = ["G3", "G4"] if fault == "table row left out" else [faults2.OWNER[fault]] if fault else []
    assert failed2(r) == want, score.show(r)
    if not fault:
        assert r["rows"]["G2"]["status"] == r["rows"]["G4"]["status"] == "pass", score.show(r)


@pytest.mark.parametrize("fault", [None, "bolt circle left out", "wrong bolt circle"])
def test_bolt_circle(more, tmp_path, fault):
    import faults2
    r = run(more[1], tmp_path, text=faults2.ring_sheet(fault))
    assert failed2(r) == ([faults2.RING[fault]] if fault else []), score.show(r)
    if not fault:
        assert r["rows"]["G2"]["status"] == r["rows"]["G4"]["status"] == "pass", score.show(r)


@pytest.mark.parametrize("fault", [None, "mirrored view", "drawn from behind"])
def test_a_view_of_the_wrong_side_is_a_wrong_value(tmp_path, fault):
    """Every sheet we made was a mirror image in FRONT and RIGHT, and the scorer tried both ways round and took the one
    that fitted (12-27): the values are all true here, and a part made to the sheet is the other hand."""
    import faults2
    faults2.sided(str(tmp_path / "s.step"))
    r = run(truth.read(str(tmp_path / "s.step")), tmp_path, text=faults2.sided_sheet(fault))
    assert ("G2" in failed(r)) == bool(fault), score.show(r)


@pytest.mark.parametrize("count,wrong", [("", False), ("2× ", False), ("3× ", True)])
def test_a_drill_through_two_walls_is_one_hole_or_two(tmp_path, count, wrong):
    import faults2
    faults2.channel(str(tmp_path / "c.step"))
    r = run(truth.read(str(tmp_path / "c.step")), tmp_path, text=faults2.channel_sheet(count))
    assert ("G2" in failed(r)) == wrong, score.show(r)


@pytest.mark.parametrize("count,wrong", [("2× ", False), ("3× ", True)])
def test_a_hole_chamfered_at_both_ends_has_two(tmp_path, count, wrong):
    import faults2
    faults2.bushed(str(tmp_path / "h.step"))
    r = run(truth.read(str(tmp_path / "h.step")), tmp_path, text=faults2.bushed_sheet(count))
    assert ("G2" in failed(r)) == wrong, score.show(r)


@pytest.mark.parametrize("count,wrong,free", [("2× ", False, 0), ("3× ", True, 0), ("", False, 1)])
def test_a_counted_angle_speaks_for_each_wall_and_no_more(tmp_path, count, wrong, free):
    import faults2
    faults2.tapered(str(tmp_path / "h.step"))
    r = run(truth.read(str(tmp_path / "h.step")), tmp_path, text=faults2.tapered_sheet(count))
    assert ("G2" in failed(r)) == wrong, score.show(r)
    assert sum("slant angle" in f for f in r["rows"]["G4"]["findings"]) == free, score.show(r)


def test_an_arc_angle_is_tied_by_the_arrow_on_the_wall(tmp_path):
    import faults2
    faults2.tapered(str(tmp_path / "h.step"))
    r = run(truth.read(str(tmp_path / "h.step")), tmp_path, text=faults2.tapered_sheet("2× ", arc=True))
    assert not r["rows"]["G2"]["unresolved"] and "G2" not in failed(r), score.show(r)


def test_a_callout_that_cannot_be_tied_is_not_called_missing(plate, tmp_path):
    t = HUMAN.replace("d V1 6 600 400 thru", "d V1 6 640 520 thru")
    r = score.score(plate, human(tmp_path, t))
    assert r["rows"]["G3"]["status"] == "not measured", score.show(r)


@pytest.mark.parametrize("lines,invented", [
    (["THIRD-ANGLE PROJECTION.", "GENERAL TOLERANCES: TO BE", "CONFIRMED."], []),
    (["ALL DIMENSIONS IN MILLIMETRES", "UNLESS OTHERWISE STATED.", "GENERAL", "TOLERANCES: ISO 2768-m."],
     ["note: GENERAL TOLERANCES: ISO 2768-m."])])
def test_a_note_broken_over_lines_is_read_whole(tmp_path, lines, invented):
    import faults2, svg
    t = "".join('<text class="notes-strip" x="25" y="%d">%s</text>' % (270 + 5 * i, w) for i, w in enumerate(lines))
    (tmp_path / "n.svg").write_text(faults2.tapered_sheet("").replace("</svg>", t + "</svg>"), encoding="utf-8")
    assert svg.read(str(tmp_path / "n.svg"))["invented"] == invented


@pytest.mark.parametrize("scale,own,good", [("1", "", True), ("5", "", False), ("5", ' stroke-width="0.1"', True),
                                            ("1", ' stroke-width="0.1"', False)])
def test_line_widths_are_judged_as_printed(tmp_path, scale, own, good):
    import re, faults2, svg
    t, n = re.subn(r"scale\(1 -1\)( ?)\"", lambda m: "scale(%s -%s)%s\"%s" % (scale, scale, m.group(1), own),
                   faults2.tapered_sheet(""))
    assert n
    (tmp_path / "w.svg").write_text(t, encoding="utf-8")
    checks = svg.read(str(tmp_path / "w.svg"))["checks"]
    assert [v for k, v in checks.items() if k.startswith("outlines")] == [good]
