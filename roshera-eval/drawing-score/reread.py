"""Compare the first transcription with the second reading, item by item (view, value, count, depth, tolerance)."""
import collections, os, re, sys
import guard
from sheet import parse_text
sys.stdout.reconfigure(encoding="utf-8")


def item(v, n, dep, tol):
    return (round(float(v), 4), int(n or 1), float(dep) if dep else None, tuple(sorted(tol)) if tol else None)


second = collections.defaultdict(collections.Counter)
for line in open(os.path.join(guard.HERE, "human2", "second_reading.txt"), encoding="utf-8"):
    if line[0] == "#" or not line.strip():
        continue
    head, rest = line.split(":")
    for t in rest.split():
        m = re.fullmatch(r"([\d.]+)(?:x(\d+))?(?:v([\d.]+))?(?:([+-][\d.]+)/([+-]?[\d.]+))?", t)
        tol = [float(m.group(4)), float(m.group(5))] if m.group(4) else None
        second[tuple(head.split())][item(m.group(1), m.group(2), m.group(3), tol)] += 1
tot = bad = 0
for (pid, view), c2 in second.items():
    s = parse_text(os.path.join(guard.HERE, "human", pid + ".txt"))
    c1 = collections.Counter(item(d["value"], d.get("n"), d.get("depth"), d.get("tol")) for d in s["dims"] if d["view"] == view)
    n = max(sum(c1.values()), sum(c2.values()))
    a, b = c1 - c2, c2 - c1
    k = max(sum(a.values()), sum(b.values()))
    tot, bad = tot + n, bad + k
    if k:
        print(pid, view, "first only", list(a.elements()), "second only", list(b.elements()))
print("items %d, disagree %d = %.1f %%" % (tot, bad, 100 * bad / tot))
