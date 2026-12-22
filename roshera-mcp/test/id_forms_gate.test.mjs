/**
 * Every tool that names a part takes EITHER id (2026-12-04 round 2), and the
 * unsound-base gate meets a part named by part_id exactly as it meets one
 * named by object_uuid.
 *
 * `boolean`, `boolean_many`, `shell`, `drill_pattern`, `transform` and
 * `export_part` took object_uuid only; agents pass the part_id every
 * inspect/render tool speaks (pilot P4). Each now resolves a part_id to the
 * live uuid (core.ts `resolvePartRef` / `resolvePartRefs`) and sends THAT, so
 * the backend's own unsound-base gate (which these routes all run) judges the
 * very part named; the MCP pre-flight is kept only for drill_pattern, and
 * reads both its fields.
 *
 * Real modules (src compiled to test/.build) against a stub backend that
 * records what reached the wire.
 *
 *   Build:  npm run test:gates:build
 *   Run:    node test/id_forms_gate.test.mjs
 *
 * Proves:
 *   (f1) each tool given a part_id sends that part's live uuid to its route;
 *   (f2) for each tool, a part_id naming an UNSOUND part is refused as its
 *        uuid is: by the backend gate (typed, the resolved uuid on the wire)
 *        or, for drill_pattern, by the MCP pre-flight before a bore exists;
 *   (f3) a dead part_id is refused typed (part_not_live) by each tool, nothing sent;
 *   (f4) boolean_many resolves every tool part_id BEFORE step 1 (part_ids
 *        renumber after a boolean; the stub renumbers them);
 *   (f5) two lists, or an empty tool list, are refused typed;
 *   (f6) acknowledge_unsound still lets a part_id through the gate (the
 *        deliberate repair flow keeps working in the new form).
 */

import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { pathToFileURL } from "node:url";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const U = (n) => `${String(n).padStart(8, "0")}-0000-4000-8000-000000000000`;
const UNSOUND = 9;
const OUT = mkdtempSync(join(tmpdir(), "roshera-idforms-"));

/** part_id → uuid, as the live scene answers. boolean_many's test renumbers it. */
let scene = new Map([[7, U(7)], [8, U(8)], [9, U(9)], [10, U(10)], [11, U(11)]]);
const wire = []; // {route, body}
let renumberOnBoolean = false;
/** Routes whose handler gates its operands itself (the backend's gate). */
const GATED_BY_BACKEND = new Set(["/api/geometry/boolean", "/api/geometry/shell", "/api/geometry/transform", "/api/export"]);
const backendRefusals = [];
const perceptionReads = []; // part ids whose perception was read

const stub = http.createServer((req, res) => {
  const url = (req.url ?? "").split("?")[0];
  const send = (obj, status = 200) => {
    res.writeHead(status, { "Content-Type": "application/json" });
    res.end(JSON.stringify(obj));
  };
  let raw = "";
  req.on("data", (c) => (raw += c));
  req.on("end", () => {
    const body = raw.length ? JSON.parse(raw) : {};
    let m;
    if (req.method === "POST" && url === "/api/timeline/checkpoint") return send({ id: "cp", name: body.name });
    if (req.method === "POST" && url === "/api/blackboard/entries") return send({ id: "bb", text: body.text, author: "agent", createdAt: 0, updatedAt: 0 });
    // Read by a batch before its first step (what it would be undone on).
    if (req.method === "GET" && url === "/api/timeline/sessions") return send({ sessions: [] });
    if (req.method === "GET" && url === "/api/scene/snapshot") {
      return send({ objects: [...scene].map(([sid, id]) => ({ id, analytical_geometry: { solid_id: sid } })) });
    }
    if (req.method === "GET" && (m = url.match(/^\/api\/agent\/parts\/(\d+)\/perception$/))) {
      perceptionReads.push(Number(m[1]));
      const bad = Number(m[1]) === UNSOUND;
      return send({ sound: !bad, verdict: bad ? "UNSOUND — open edges" : "SOUND", valid: !bad, watertight: !bad });
    }
    if (req.method === "GET" && /^\/api\/agent\/parts\/\d+$/.test(url)) {
      return send({ id: 7, location: { center_world: [0, 0, 0], dimensions_world: [1, 1, 1] } });
    }
    if (req.method === "GET" && url === "/api/agent/parts") return send([...scene.keys()].map((id) => ({ id })));
    if (req.method === "GET" && url === "/api/document/units") return send({ unit: "mm" });
    if (req.method === "GET" && url === "/download/x.step") {
      res.writeHead(200, { "Content-Type": "application/octet-stream" });
      return res.end("ISO-10303-21;");
    }
    if (req.method === "POST" && url.startsWith("/api/")) {
      wire.push({ route: url, body });
      // The backend's own unsound-base gate (main.rs::refuse_unsound_base,
      // export.rs::export_soundness_gate): it refuses any operand that is the
      // unsound part, typed, unless acknowledge_unsound is literally true.
      const operands = [body.object, body.object_a, body.object_b, ...(Array.isArray(body.objects) ? body.objects : [])];
      if (GATED_BY_BACKEND.has(url) && operands.includes(U(UNSOUND)) && body.acknowledge_unsound !== true) {
        backendRefusals.push(url);
        return send(
          {
            error_code: "unsound_base",
            error: `solid ${UNSOUND} is UNSOUND by the kernel's live verdict (UNSOUND) — would stack new work onto a defective solid.`,
            retryable: false,
            hint: "re-issue with acknowledge_unsound: true if this is the deliberate repair",
            details: { gate: "unsound_base", solid_id: UNSOUND, verdict: "UNSOUND" },
            success: false,
          },
          409,
        );
      }
      if (url === "/api/geometry/boolean" && renumberOnBoolean) {
        // A boolean mints a NEW part_id for its result: every other id shifts.
        scene = new Map([...scene].map(([sid, id]) => [sid + 100, id]));
      }
      if (url === "/api/export") return send({ download_url: "/download/x.step", export_time_ms: 1 });
      if (url === "/api/geometry/cylinder") return send({ object: { id: U(50) }, solid_id: 50, perception: { sound: true } });
      return send({ object: { id: body.object ?? body.object_a ?? U(7) }, solid_id: 7, perception: { sound: true } });
    }
    send({});
  });
});
stub.listen(0, "127.0.0.1");
await once(stub, "listening");
process.env.ROSHERA_URL = `http://127.0.0.1:${stub.address().port}`;

const { buildTable } = await import(pathToFileURL(join(HERE, ".build", "surface.js")).href);
const { resetSessionGates } = await import(pathToFileURL(join(HERE, ".build", "gates.js")).href);
const table = buildTable();
const call = (name, args) => table.get(name).handler(args, {});

let passed = 0;
let failed = 0;
async function check(label, fn) {
  try {
    await fn();
    passed++;
    console.log(`  ok - ${label}`);
  } catch (e) {
    failed++;
    console.log(`  not ok - ${label}\n      ${String(e?.message ?? e).split("\n").join("\n      ")}`);
  }
}

resetSessionGates();
{
  const cp = await call("timeline_checkpoint", { name: "id forms proof — bracket 80 x 40 x 10 with two bores" });
  assert.notEqual(cp.isError, true, cp.content?.[0]?.text);
}

/** Each tool, called naming its part(s) by part_id; `route` is what must carry the uuid. */
const savePath = (n) => join(OUT, `${n}.step`);
const CASES = [
  { tool: "shell", args: (p) => ({ part_id: p, thickness: 1 }), route: "/api/geometry/shell", sent: (b) => b.object },
  { tool: "transform", args: (p) => ({ part_id: p, translation: [1, 0, 0] }), route: "/api/geometry/transform", sent: (b) => b.object },
  { tool: "drill_pattern", args: (p) => ({ part_id: p, plane: "xy", cx: 0, cy: 0, z_offset: -1, start_angle_deg: 0, count: 1, ring_r: 5, hole_r: 1, depth: 20 }), route: "/api/geometry/boolean", sent: (b) => b.object_a },
  { tool: "boolean", args: (p) => ({ op: "union", part_id_a: p, part_id_b: 8 }), route: "/api/geometry/boolean", sent: (b) => b.object_a },
  { tool: "boolean", label: "boolean (tool operand)", args: (p) => ({ op: "union", part_id_a: 8, part_id_b: p }), route: "/api/geometry/boolean", sent: (b) => b.object_b },
  { tool: "boolean_many", args: (p) => ({ op: "union", base_part_id: p, tool_part_ids: [8] }), route: "/api/geometry/boolean", sent: (b) => b.object_a },
  { tool: "export_part", args: (p) => ({ part_ids: [p], file_name: "x.step", save_path: savePath(p) }), route: "/api/export", sent: (b) => b.objects?.[0] },
];
const name = (c) => c.label ?? c.tool;

await check("(f1) each tool given a part_id sends that part's live uuid", async () => {
  for (const c of CASES) {
    const n = wire.length;
    const r = await call(c.tool, c.args(7));
    assert.notEqual(r.isError, true, `${name(c)}: ${r.content?.[0]?.text}`);
    const hit = wire.slice(n).find((w) => w.route === c.route);
    assert.ok(hit, `${name(c)} reached ${c.route}`);
    assert.equal(c.sent(hit.body), U(7), `${name(c)} sent part 7's uuid`);
  }
});

const gateOf = (r) => {
  try {
    return JSON.parse(r.content[0].text).gate;
  } catch {
    return null;
  }
};

await check("(f2) a part_id naming an UNSOUND part is refused as its uuid is: by the backend's gate, typed — or, for drill_pattern, by the MCP pre-flight before a bore is made", async () => {
  for (const c of CASES) {
    const n = wire.length;
    const reads = perceptionReads.length;
    const r = await call(c.tool, c.args(UNSOUND));
    assert.equal(r.isError, true, `${name(c)} refused`);
    if (c.tool === "drill_pattern") {
      assert.equal(gateOf(r), "unsound_base", `drill_pattern refused by the MCP pre-flight: ${r.content?.[0]?.text?.slice(0, 200)}`);
      assert.deepEqual(wire.slice(n), [], "no bore cylinder, nothing at all reached the backend");
      continue;
    }
    assert.equal(r.structuredContent?.error_code, "unsound_base", `${name(c)} carries the backend's typed refusal: ${r.content?.[0]?.text?.slice(0, 200)}`);
    assert.equal(r.structuredContent?.details?.gate, "unsound_base");
    const hit = wire.slice(n).find((w) => w.route === c.route);
    assert.ok(hit, `${name(c)} reached the backend, which gated it`);
    assert.equal(c.sent(hit.body), U(UNSOUND), `${name(c)}: the backend gated the very part the part_id named`);
    assert.equal(perceptionReads.length, reads, `${name(c)}: no MCP pre-flight verdict read`);
  }
  // parity: the same part by uuid, the same backend refusal
  const byUuid = await call("shell", { object: U(UNSOUND), thickness: 1 });
  assert.equal(byUuid.structuredContent?.error_code, "unsound_base");
  const drillByUuid = await call("drill_pattern", { ...CASES[2].args(UNSOUND), part_id: undefined, object: U(UNSOUND) });
  assert.equal(gateOf(drillByUuid), "unsound_base");
});

await check("(f3) a dead part_id is refused typed by each tool; nothing sent", async () => {
  for (const c of CASES) {
    const n = wire.length;
    const r = await call(c.tool, c.args(42));
    assert.equal(r.isError, true, `${name(c)} refused`);
    assert.equal(r.structuredContent?.error_code, "part_not_live", `${name(c)}: ${r.content?.[0]?.text?.slice(0, 200)}`);
    assert.equal(wire.length, n, `${name(c)}: nothing reached the backend`);
  }
});

await check("(f4) boolean_many resolves every tool part_id before step 1", async () => {
  renumberOnBoolean = true;
  try {
    const n = wire.length;
    const r = await call("boolean_many", { op: "difference", base_part_id: 7, tool_part_ids: [10, 11] });
    assert.notEqual(r.isError, true, r.content?.[0]?.text);
    const steps = wire.slice(n).filter((w) => w.route === "/api/geometry/boolean");
    assert.deepEqual(steps.map((s) => s.body.object_b), [U(10), U(11)], "step 2 used part 11's uuid, though 11 was renumbered by step 1");
  } finally {
    renumberOnBoolean = false;
    scene = new Map([[7, U(7)], [8, U(8)], [9, U(9)], [10, U(10)], [11, U(11)]]);
  }
});

await check("(f5) two lists, or no tool at all, are refused typed", async () => {
  const n = wire.length;
  const both = await call("boolean_many", { op: "union", base: U(7), tools: [U(8)], tool_part_ids: [8] });
  assert.equal(both.structuredContent?.error_code, "part_ref_mismatch");
  const none = await call("boolean_many", { op: "union", base: U(7) });
  assert.equal(none.structuredContent?.error_code, "missing_part_ref");
  const neither = await call("boolean", { op: "union", part_id_a: 7 });
  assert.equal(neither.structuredContent?.error_code, "missing_part_ref");
  assert.match(neither.structuredContent.reason, /part_id_b .* or object_b/);
  const clash = await call("boolean", { op: "union", part_id_a: 7, object_a: U(8), part_id_b: 8 });
  assert.equal(clash.structuredContent?.error_code, "part_ref_mismatch");
  assert.equal(wire.length, n, "nothing reached the backend");
});

await check("(f6) acknowledge_unsound lets a part_id through the gate, as it does a uuid", async () => {
  const n = wire.length;
  const r = await call("shell", { part_id: UNSOUND, thickness: 1, acknowledge_unsound: true });
  assert.notEqual(gateOf(r), "unsound_base");
  const hit = wire.slice(n).find((w) => w.route === "/api/geometry/shell");
  assert.ok(hit, "the acknowledged repair reached the route");
  assert.equal(hit.body.object, U(UNSOUND));
  assert.equal(hit.body.acknowledge_unsound, true);
});

stub.close();
rmSync(OUT, { recursive: true, force: true });
console.log(`\nid_forms_gate: ${passed} passed, ${failed} failed`);
if (failed > 0) process.exit(1);
