"""Tests for trend.py -- one row per full bench run.

Run: python -X utf8 -m pytest roshera-eval/drawing-bench/test_trend.py -q
"""
import json
import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import trend  # noqa: E402


def part(run, pid, nudges, ms):
    d = os.path.join(run, str(pid))
    os.makedirs(d)
    with open(os.path.join(d, "summary.json"), "w", encoding="utf-8") as f:
        json.dump(
            {
                "stage": "done",
                "sheet": {"ms": 100},
                "rules": {
                    "by_id": {"read.look_every_side": 1, "draft.locate_every_station": nudges - 1},
                    "by_grade": {"nudge": nudges, "inform": 2},
                    "ms": ms,
                },
            },
            f,
        )


class RulesColumns(unittest.TestCase):
    def test_rules_columns(self):
        """nudges/part is the median of the parts' nudge counts, rules_ms the
        median rulebook time; a run with no rules recorded shows neither."""
        with tempfile.TemporaryDirectory() as run:
            for pid, nudges, ms in [(101, 2, 10), (102, 9, 40), (103, 5, 20)]:
                part(run, pid, nudges, ms)
            r = trend.row(run)
            self.assertEqual(r["nudges/part"], 5)
            self.assertEqual(r["rules_ms"], 20)
        with tempfile.TemporaryDirectory() as run:
            d = os.path.join(run, "101")
            os.makedirs(d)
            with open(os.path.join(d, "summary.json"), "w", encoding="utf-8") as f:
                json.dump({"stage": "done", "sheet": {"ms": 100}}, f)
            r = trend.row(run)
            self.assertIsNone(r["nudges/part"])
            self.assertIsNone(r["rules_ms"])


if __name__ == "__main__":
    unittest.main()
