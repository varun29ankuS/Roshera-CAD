/**
 * Every operation's result carries its timeline step, and so does its board
 * row (Blackboard round R, 2026-12-22).
 *
 * The api-server now answers `sequence` -- the timeline step the request
 * recorded (api-server/src/recorded_step.rs) -- on every modelling route.
 * Each MCP operation tool builds its OWN result (okp({...})), so a field the
 * backend sends is lost unless the tool copies it; and the board row
 * (step_rows.ts) reads `sequence` from the tool's result. This is the
 * disconnection gate for that field: a stub backend answers a distinct
 * `sequence` on every route, and each tool's result AND its row must carry
 * exactly that number. A composite (boolean_many, drill_pattern) runs several
 * booleans and carries the LAST one's step: the part at that step is the
 * finished result.
 *
 *   Build:  npx tsc -p tsconfig.json --outDir test/.build
 *   Run:    node test/step_sequence.test.mjs
 */

import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const UUID = "5a5a5a5a-0000-4000-8000-0000000000c3";
const TOOL_A = "5a5a5a5a-0000-4000-8000-0000000000c4";
const TOOL_B = "5a5a5a5a-0000-4000-8000-0000000000c5";
const CSKETCH = "5a5a5a5a-0000-4000-8000-0000000000c6";

/** The step each route answers. Booleans count up, so a composite's LAST is known. */
const STEP = {
  "/api/geometry/box": 11,
  "/api/geometry/cylinder": 12,
  "/api/geometry": 13,
  "/api/geometry/cone": 14,
  "/api/geometry/revolve": 15,
  "/api/geometry/nurbs_loft": 16,
  "/api/geometry/height_field": 25,
  "/api/geometry/scaled_loft": 26,
  "/api/geometry/path_sweep": 27,
  "/api/sketch/sk-1/extrude": 17,
  [`/api/csketch/${CSKETCH}/extrude`]: 18,
  [`/api/csketch/${CSKETCH}/revolve`]: 19,
  "/api/geometry/fillet": 20,
  "/api/geometry/chamfer": 21,
  "/api/geometry/shell": 22,
  "/api/geometry/transform": 23,
  "/api/geometry/import_step": 24,
};
let booleanStep = 100;

let boardTexts = [];
/** When set, the stub's replies carry no step (an older server, or a request that recorded none). */
let omitStep = false;

const stub = http.createServer((req, res) => {
  const url = req.url ?? "";
  let raw = "";
  req.on("data", (c) => (raw += c));
  req.on("end", () => {
    const body = raw.length ? JSON.parse(raw) : undefined;
    const send = (status, payload) => {
      if (omitStep && payload && typeof payload === "object") delete payload.sequence;
      res.writeHead(status, { "Content-Type": "application/json" });
      res.end(JSON.stringify(payload));
    };
    if (req.method === "POST" && url === "/api/blackboard/entries") {
      boardTexts.push(body?.text);
      return send(200, { id: `bb-${boardTexts.length}`, text: body?.text, author: "agent" });
    }
    if (req.method === "POST" && url === "/api/timeline/checkpoint") return send(200, { id: "cp-1", name: body?.name });
    if (req.method === "GET" && url === "/api/timeline/sessions") return send(200, { sessions: [], count: 0 });
    if (req.method === "GET" && url === "/api/document/units") return send(200, { unit: "mm" });
    if (req.method === "GET" && url === "/api/scene/snapshot") {
      return send(200, { objects: [{ id: UUID, analytical_geometry: { solid_id: 7 } }] });
    }
    if (req.method === "GET" && url === "/api/agent/parts") return send(200, [{ id: 7 }]);
    if (req.method === "GET" && url === "/api/agent/parts/7") {
      return send(200, { id: 7, location: { center_world: [0, 0, 8], dimensions_world: [120, 80, 16] } });
    }
    if (req.method === "GET" && url.startsWith("/api/agent/parts/7/perception")) {
      return send(200, { sound: true, brep_valid: true, watertight: true, manifold: true, volume: 153600 });
    }
    if (req.method === "POST" && url === "/api/geometry/boolean") {
      booleanStep += 1;
      return send(200, { success: true, solid_id: 7, object: { id: UUID }, sequence: booleanStep });
    }
    if (req.method === "POST" && url === "/api/geometry/import_step") {
      return send(200, { success: true, objects: [{ id: UUID, solid_id: 7, name: "imported" }], sequence: STEP[url] });
    }
    if (req.method === "POST" && url === "/api/geometry/fillet") {
      return send(200, { success: true, solid_id: 7, object: { id: UUID }, filleted_edges: [5], skipped_edges: [], sequence: STEP[url] });
    }
    if (req.method === "POST" && Object.prototype.hasOwnProperty.call(STEP, url)) {
      return send(200, { success: true, solid_id: 7, object: { id: UUID }, sequence: STEP[url] });
    }
    send(404, {});
  });
});
stub.listen(0, "127.0.0.1");
await once(stub, "listening");
process.env.ROSHERA_URL = `http://127.0.0.1:${stub.address().port}`;
process.env.ROSHERA_MCP_PERCEPTION_TIMEOUT_MS = "400";

const { buildTable } = await import(pathToFileURL(join(HERE, ".build", "surface.js")).href);
const { stepRowsFlushed } = await import(pathToFileURL(join(HERE, ".build", "step_rows.js")).href);
const table = buildTable();
const call = (name, args) => table.get(name).handler(args, {});

const FENCE_RE = /```roshera:step\n([\s\S]*?)\n```/g;
const rows = () => boardTexts.flatMap((t) => [...String(t).matchAll(FENCE_RE)].map((m) => JSON.parse(m[1])));
/** The tool's own payload: structuredContent, else its first JSON text block. */
function payloadOf(r) {
  if (r?.structuredContent && typeof r.structuredContent === "object") return r.structuredContent;
  for (const c of r?.content ?? []) {
    if (c?.type !== "text") continue;
    try {
      return JSON.parse(c.text);
    } catch {
      // not JSON
    }
  }
  return null;
}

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

const cp = await call("timeline_checkpoint", { name: "bracket with two bores and rounded edges", branch: "main" });
assert.notEqual(cp.isError, true, JSON.stringify(cp));

const ring = (z) => [[10, 0, z], [0, 10, z], [-10, 0, z], [0, -10, z]];

/** [tool, args, the step its result and row must carry] */
const CASES = [
  ["create_box", { plane: "xy", cx: 0, cy: 0, width: 120, depth: 80, height: 16 }, () => 11],
  ["create_cylinder", { plane: "xy", cx: 0, cy: 0, radius: 5, height: 20 }, () => 12],
  ["create_sphere", { radius: 5 }, () => 13],
  ["create_cone", { base_radius: 5, top_radius: 1, height: 8 }, () => 14],
  ["revolve", { profile: [[2, 0], [5, 0], [5, 8], [2, 8]] }, () => 15],
  ["nurbs_loft", { sections: [ring(0), ring(10)] }, () => 16],
  ["height_field", { size: [8, 6], heights: [[2, 3], [4, 3]] }, () => 25],
  ["scaled_loft", { outer: [[0, 0], [4, 0], [0, 4]], height: 3, scale: 0.5 }, () => 26],
  ["path_sweep", { outer: [{ kind: "circle", center: [0, 0], radius: 1 }], path: { control_points: [[0, 0, 0], [0, 0, 5], [3, 0, 9], [8, 0, 9]] } }, () => 27],
  ["sketch_extrude", { sketch_id: "sk-1", distance: 5 }, () => 17],
  ["psketch_extrude", { csketch_id: CSKETCH, distance: 5 }, () => 18],
  ["psketch_revolve", { csketch_id: CSKETCH, axis_origin: [0, 0], axis_direction: [0, 1] }, () => 19],
  ["fillet_edges", { part_id: 7, radius: 1, edge_ids: [5] }, () => 20],
  ["chamfer_edges", { part_id: 7, distance: 1, edge_ids: [5] }, () => 21],
  ["shell", { object: UUID, thickness: 1, faces_to_remove: [3] }, () => 22],
  ["transform", { object: UUID, translation: [1, 0, 0] }, () => 23],
  ["import_step", { path: "C:/parts/bracket.step" }, () => 24],
  ["boolean", { op: "difference", object_a: UUID, object_b: TOOL_A }, () => booleanStep],
  ["boolean_many", { op: "difference", base: UUID, tools: [TOOL_A, TOOL_B] }, () => booleanStep],
  ["drill_pattern", { object: UUID, plane: "xy", cx: 0, cy: 0, z_offset: -1, start_angle_deg: 0, count: 2, ring_r: 20, hole_r: 2, depth: 30 }, () => booleanStep],
];

for (const [tool, args, expected] of CASES) {
  await check(`${tool}: its result and its board row carry the step the server answered`, async () => {
    await stepRowsFlushed();
    boardTexts = [];
    const r = await call(tool, args);
    assert.notEqual(r.isError, true, `${tool} failed: ${r.content?.[0]?.text}`);
    const want = expected();
    const data = payloadOf(r);
    assert.equal(data?.sequence, want, `${tool} result: ${JSON.stringify(data)}`);
    await stepRowsFlushed();
    const got = rows();
    assert.equal(got.length, 1, `${tool} rows: ${JSON.stringify(boardTexts)}`);
    assert.equal(got[0].sequence, want, `${tool} row: ${JSON.stringify(got[0])}`);
  });
}

await check("a composite carries its LAST boolean's step, not its first", async () => {
  const before = booleanStep;
  const r = await call("boolean_many", { op: "union", base: UUID, tools: [TOOL_A, TOOL_B, TOOL_A] });
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  assert.equal(booleanStep, before + 3, "three booleans ran");
  assert.equal(payloadOf(r)?.sequence, before + 3);
});

await check("a result whose server sent no step carries none, and neither does its row (never invented)", async () => {
  await stepRowsFlushed();
  boardTexts = [];
  omitStep = true;
  try {
    const r = await call("create_box", { plane: "xy", cx: 0, cy: 0, width: 10, depth: 10, height: 10 });
    assert.notEqual(r.isError, true, r.content?.[0]?.text);
    assert.ok(!("sequence" in (payloadOf(r) ?? {})), JSON.stringify(payloadOf(r)));
    await stepRowsFlushed();
    const got = rows();
    assert.equal(got.length, 1);
    assert.ok(!("sequence" in got[0]), JSON.stringify(got[0]));
  } finally {
    omitStep = false;
  }
});

stub.close();
if (failures > 0) {
  console.error(`\nstep_sequence: ${failures} FAILED`);
  process.exit(1);
}
console.log("\nstep_sequence: all passed");
process.exit(0);
