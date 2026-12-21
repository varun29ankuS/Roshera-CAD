/**
 * blackboard step rows — one ```roshera:step``` row per operation, refused
 * when it would not fit (Blackboard round B1, 2026-12-21).
 *
 * The board shows each operation the agent ran as one short row: the
 * operation's icon, a title (verb + object), ONE value and a status. The row
 * is built here BY CONSTRUCTION from `blackboard_add_entry`'s `step` argument,
 * so the agent never hand-writes the JSON, and a row over the limit is
 * REFUSED with the count — never cut short on screen. The app's schema
 * (roshera-app/src/lib/blackboard-cards.ts `stepCardSchema`) enforces the
 * same limit and list; roshera-app/test/blackboard-step.test.mjs checks the
 * two sources agree.
 *
 *   Build the fixture first (never touches dist/):
 *     npx tsc -p tsconfig.json --outDir test/.build
 *   Run:
 *     node test/blackboard_step.test.mjs
 */

import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

const { buildStepFence, stepRefusal, textStepRefusal, STEP_TITLE_MAX, STEP_OPS } = await import(
  pathToFileURL(join(HERE, ".build", "tools", "blackboard.js")).href
);
const { buildTable } = await import(pathToFileURL(join(HERE, ".build", "surface.js")).href);
const { toolJsonSchema, estimateTokens } = await import(
  pathToFileURL(join(HERE, ".build", "registry.js")).href
);

let failures = 0;
async function check(name, fn) {
  try {
    await fn();
    console.log(`  PASS  ${name}`);
  } catch (e) {
    failures++;
    console.error(`  FAIL  ${name}\n        ${e.message}`);
  }
}

const FENCE_RE = /^```roshera:step\n(.*)\n```$/s;

await check("a valid step becomes one roshera:step fence, JSON inside", () => {
  const step = { op: "hole", title: "Hole ×4 counterbored M8", value: "Ø15 × 8.6", status: "done" };
  assert.equal(stepRefusal(step), null);
  const fence = buildStepFence(step);
  const m = FENCE_RE.exec(fence);
  assert.ok(m, `fence shape: ${fence}`);
  assert.deepEqual(JSON.parse(m[1]), step);
});

await check("the details go into the row's detail, behind its arrow", () => {
  const fence = buildStepFence({ op: "fillet", title: "Fillet 4 bore rims", value: "R6", status: "refused", reason: "R6 is above the 4.2 mm limit at the rim." }, "blend failed: r_max = 4.2 mm at edge 23");
  const json = JSON.parse(FENCE_RE.exec(fence)[1]);
  assert.equal(json.detail, "blend failed: r_max = 4.2 mm at edge 23");
  assert.equal(json.reason, "R6 is above the 4.2 mm limit at the rim.");
});

await check(`a row over ${STEP_TITLE_MAX} characters is refused with its count`, () => {
  const title = "Fillet every outside edge of the mounting plate top";
  const why = stepRefusal({ op: "fillet", title, value: "R5", status: "done" });
  assert.ok(why, "refused");
  assert.match(why, new RegExp(`at most ${STEP_TITLE_MAX}`));
  assert.match(why, new RegExp(String([...title].length + 1 + 2)));
});

await check("an unknown operation is refused and the valid ones are named", () => {
  const why = stepRefusal({ op: "weld", title: "Weld seam", status: "done" });
  assert.ok(why);
  assert.match(why, /weld/);
  for (const op of ["box", "hole", "fillet", "check"]) assert.ok(why.includes(op), op);
  assert.ok(STEP_OPS.includes("other"), "a catch-all exists, so nothing has to be forced");
});

await check("an unknown status, an empty title or a two-line reason is refused", () => {
  assert.ok(stepRefusal({ op: "box", title: "Plate", status: "ok" }));
  assert.ok(stepRefusal({ op: "box", title: "  ", status: "done" }));
  assert.ok(stepRefusal({ op: "fillet", title: "Fillet", status: "refused", reason: "a\nb" }));
});

await check("a hand-written step fence in text is held to the same limit", () => {
  const long = '```roshera:step\n{"op":"box","title":"' + "x".repeat(60) + '","status":"done"}\n```';
  assert.match(textStepRefusal(long) ?? "", new RegExp(`at most ${STEP_TITLE_MAX}`));
  assert.equal(textStepRefusal("Sized the counterbores for M8."), null);
  assert.equal(textStepRefusal(buildStepFence({ op: "box", title: "Plate", value: "120 × 80 × 16", status: "done" })), null);
});

await check("blackboard_add_entry refuses an over-long step with a typed error, before writing", async () => {
  const entry = buildTable().get("blackboard_add_entry");
  const r = await entry.handler({ step: { op: "box", title: "y".repeat(60), status: "done" } }, {});
  assert.equal(r.isError, true);
  assert.equal(r.structuredContent?.refused, true);
  assert.match(r.structuredContent.reason, new RegExp(`at most ${STEP_TITLE_MAX}`));
});

await check("blackboard_edit_entry holds an edited step row to the same limit", async () => {
  const entry = buildTable().get("blackboard_edit_entry");
  const long = '```roshera:step\n{"op":"box","title":"' + "z".repeat(60) + '","status":"done"}\n```';
  const r = await entry.handler({ id: "bb-1", text: long }, {});
  assert.equal(r.isError, true);
  assert.equal(r.structuredContent?.refused, true);
  assert.match(r.structuredContent.reason, new RegExp(`at most ${STEP_TITLE_MAX}`));
});

await check("blackboard_add_entry refuses an entry with neither text nor step", async () => {
  const entry = buildTable().get("blackboard_add_entry");
  const r = await entry.handler({}, {});
  assert.equal(r.isError, true);
  assert.equal(r.structuredContent?.refused, true);
});

await check("the tool advertises `step`, and costs no more resident text than before B1 (298 tokens)", () => {
  const entry = buildTable().get("blackboard_add_entry");
  const schema = toolJsonSchema(entry);
  assert.ok(schema.properties?.step, "step is in the schema");
  assert.ok(estimateTokens(entry) <= 298, `estimateTokens ${estimateTokens(entry)} > 298`);
  assert.match(entry.description, /one or two sentences/i);
});

if (failures > 0) {
  console.error(`\n${failures} check(s) failed`);
  process.exit(1);
}
console.log("\nPASS — step rows are built by construction and refused when too long");
