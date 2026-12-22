"""The one held-out guard. Every entry point (truth, adapter, runner, scorer) calls `allow`.

A held-out part of DraftCAD-Bench is refused by id AND by the SHA-256 of its STEP (so a renamed file is
refused too) unless `final=True`, which only the command-line flag `--final` sets."""
import csv, hashlib, json, os, re

HERE = os.path.dirname(os.path.abspath(__file__))
DATA = os.environ.get("ROSHERA_SCORE_DATA") or os.path.join(
    os.path.dirname(os.path.dirname(HERE)), ".scratch-conformance", "benchmarks", "drawings")


class HeldOut(Exception):
    pass


def split():
    with open(os.path.join(DATA, "SPLIT.json"), encoding="utf-8") as f:
        return json.load(f)


def _hashes():
    with open(os.path.join(DATA, "draftcad", "public100.csv"), encoding="utf-8") as f:
        return {r["sha256"].lower(): r["sample_id"] for r in csv.DictReader(f)}


def allow(part_id=None, step=None, final=False):
    """Raise HeldOut when the id, the file name or the file's bytes are a held-out part."""
    if final:
        return
    held = set(split()["held_out"])
    names = [n for n in (part_id, os.path.basename(step) if step else None) if n]
    for n in names:
        for h in held:
            if re.search(re.escape(h) + r"(?!\d)", n):
                raise HeldOut("%s is held out: refused without --final" % h)
    if step and os.path.isfile(step):
        with open(step, "rb") as f:
            sid = _hashes().get(hashlib.sha256(f.read()).hexdigest())
        if sid in held:
            raise HeldOut("this STEP is held-out part %s under another name: refused without --final" % sid)
