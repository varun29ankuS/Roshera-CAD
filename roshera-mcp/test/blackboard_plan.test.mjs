/**
 * blackboard plan line -- the agent states its plan as ONE ```roshera:plan```
 * line (Blackboard round B3, 2026-12-21; Varun's decision 5). The board draws
 * its steps dashed and fills each as the server's step rows arrive; the
 * engineer can reorder, skip or remove a step, which rewrites the line.
 *
 * The plan is a fence in a line's text: NO new tool and NO new argument, so
 * the resident tool text does not grow. What this file pins is the gate: a
 * malformed plan is REFUSED with a typed error before anything is written,
 * by blackboard_add_entry and by blackboard_edit_entry, with the same rules
 * as the app's `planCardSchema` (roshera-app src/lib/blackboard-cards.ts):
 * steps 1..12, each an op the board draws (the step ops plus `ask`), a title,
 * at most ONE value, title + value <= 48 characters, and one plan per line.
 *
 *   Build the fixture first (never touches dist/):
 *     npx tsc -p tsconfig.json --outDir test/.build
 *   Run:
 *     node test/blackboard_plan.test.mjs
 */

import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { readFileSync } from "node:fs";

const HERE = dirname(fileURLToPath(import.meta.url));

const bb = await import(pathToFileURL(join(HERE, ".build", "tools", "blackboard.js")).href);
const { buildTable } = await import(pathToFileURL(join(HERE, ".build", "surface.js")).href);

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

const fence = (body) => "```roshera:plan\n" + (typeof body === "string" ? body : JSON.stringify(body)) + "\n```";
const PLAN = {
  steps: [
    { op: "box", title: "Plate block", value: "120 × 80 × 16" },
    { op: "hole", title: "Hole ×4 counterbored M8", value: "Ø15 × 8.6" },
    { op: "fillet", title: "Fillet 4 corners", value: "R5" },
    { op: "check", title: "Check closed solid" },
    { op: "ask", title: "Ask clearance class, M8 holes" },
  ],
};

await check("a plan the board can draw passes; prose around it is kept", () => {
  assert.equal(typeof bb.textPlanRefusal, "function", "textPlanRefusal is exported");
  assert.equal(bb.textPlanRefusal(fence(PLAN)), null);
  assert.equal(bb.textPlanRefusal("Plan: the plate, then the holes.\n\n" + fence(PLAN)), null);
  assert.equal(bb.textPlanRefusal("No plan here."), null);
});

await check("the plan's op list is the step ops plus `ask`, and its limits match the board's", () => {
  assert.deepEqual([...bb.PLAN_OPS], [...bb.STEP_OPS, "ask"]);
  assert.equal(bb.PLAN_MAX_STEPS, 12);
  const app = readFileSync(join(HERE, "..", "..", "roshera-app", "src", "lib", "blackboard-cards.ts"), "utf8");
  assert.match(app, /export const PLAN_OPS = \[\.\.\.STEP_OPS, 'ask'\] as const/);
  assert.match(app, /export const PLAN_MAX_STEPS = 12\b/);
});

await check("a malformed plan is refused, naming what is wrong", () => {
  const why = (body) => {
    const r = bb.textPlanRefusal(fence(body));
    assert.ok(r, `not refused: ${typeof body === "string" ? body : JSON.stringify(body)}`);
    return r;
  };
  assert.match(why("steps: [box]"), /JSON/);
  assert.match(why({ steps: [] }), /1 to 12/);
  assert.match(why({ steps: Array.from({ length: 13 }, (_, i) => ({ op: "box", title: `Box ${i}` })) }), /1 to 12/);
  assert.match(why({ steps: [{ op: "weld", title: "Weld it" }] }), /weld/);
  assert.match(why({ steps: [{ op: "box", title: "  " }] }), /title/);
  assert.match(why({ steps: [{ op: "box", title: "x".repeat(46), value: "12" }] }), /at most 48/);
  assert.match(why({ steps: [{ op: "box", title: "Box", skip: false }] }), /skip/);
  assert.match(bb.textPlanRefusal(fence(PLAN) + "\n" + fence(PLAN)) ?? "", /one plan/);
});

await check("blackboard_add_entry refuses a bad plan with a typed error, before writing", async () => {
  const entry = buildTable().get("blackboard_add_entry");
  const r = await entry.handler({ text: fence({ steps: [{ op: "weld", title: "Weld it" }] }) }, {});
  assert.equal(r.isError, true);
  assert.equal(r.structuredContent?.refused, true);
  assert.match(r.structuredContent.reason, /weld/);
});

await check("blackboard_edit_entry holds an edited plan to the same rules", async () => {
  const entry = buildTable().get("blackboard_edit_entry");
  const r = await entry.handler({ id: "bb-1", text: fence({ steps: [] }) }, {});
  assert.equal(r.isError, true);
  assert.equal(r.structuredContent?.refused, true);
});

if (failures > 0) {
  console.error(`\n${failures} check(s) failed`);
  process.exit(1);
}
console.log("\nPASS — a plan line is checked before it is written");
