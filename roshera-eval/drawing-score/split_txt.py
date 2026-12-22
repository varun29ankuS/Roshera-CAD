"""stdin: several transcriptions one after another, each starting with `id`. Writes human/<id>.txt, checks they parse."""
import os, sys, guard
from sheet import parse_text
cur = None
out = {}
for l in sys.stdin.read().splitlines():
    if l.startswith("id "):
        cur = l.split()[1]
        guard.allow(part_id=cur)
        assert cur in guard.split()["work"], cur
        out[cur] = []
    out[cur].append(l)
for k, v in out.items():
    p = os.path.join(guard.HERE, "human", k + ".txt")
    if os.path.exists(p):
        sys.exit("exists already, not overwritten: " + k)
    open(p, "w", encoding="utf-8").write("\n".join(v).strip() + "\n")
    print(k, len(parse_text(p)["dims"]))
