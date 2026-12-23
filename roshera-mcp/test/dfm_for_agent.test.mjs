/**
 * dfm_check's answer as the agent reads it: every verdict, refusal and count
 * as the kernel gave them, with only the long tail of rows cut, and never
 * without saying so.
 */
import assert from "node:assert/strict";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const { dfmForAgent } = await import(pathToFileURL(join(HERE, ".build", "tools", "inspect.js")).href);

const row = (face, verdict) => ({ faces: [face], value: face, limit: 45, verdict, method: "m" });
const range = (n, f) => Array.from({ length: n }, (_, i) => f(i));

const report = {
  pack: "fdm",
  verdicts: [
    {
      rule: "fdm.overhang",
      verdict: { kind: "violation", witnesses: [1], measured: { value: 90 }, limit: { value: 45 } },
      features: [...range(40, (i) => row(i, "violation")), ...range(12, (i) => row(100 + i, "pass"))],
      refused: range(33, (i) => ({ faces: [200 + i], reason: { kind: "unsupported_topology", detail: "d" } })),
    },
    { rule: "fdm.min_bore", verdict: { kind: "not_applicable", reason: "no hole on this part" } },
    { rule: "fdm.min_wall", verdict: { kind: "pass", margin: { value: 1 } }, features: [row(1, "pass")] },
  ],
  summary: { kind: "violations", count: 1 },
  animations: [{ rule: "fdm.overhang" }],
};

const out = dfmForAgent(report);
const [overhang, bore, wall] = out.verdicts;
assert.deepEqual(overhang.verdict, report.verdicts[0].verdict, "the verdict is untouched");
assert.equal(overhang.features.filter((r) => r.verdict === "violation").length, 30);
assert.deepEqual(overhang.features[0], row(0, "violation"), "the worst stays first");
assert.equal(overhang.refused.length, 30);
assert.deepEqual(overhang.rows_left_out, { violations: 10, passes: 7, refused: 3 }, "what was cut is counted");
assert.deepEqual(bore, report.verdicts[1], "nothing to check reaches the agent as that");
assert.deepEqual(wall, report.verdicts[2], "a short rule is verbatim, with no left-out note");
assert.deepEqual(out.summary, report.summary);
assert.deepEqual(out.animations, report.animations);
assert.equal(report.verdicts[0].features.length, 52, "the kernel's answer is not changed in place");
const refusal = { error: "dfm_stale_solid", remedy: "verify_part" };
assert.deepEqual(dfmForAgent(refusal), refusal);

console.log("dfm_for_agent: ok");
