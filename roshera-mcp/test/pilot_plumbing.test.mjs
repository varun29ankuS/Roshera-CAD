/**
 * Tool-surface defects the 2026-12-04 pilots hit (vault Research
 * 2026-12-04-neon-pilot-gaps.md T1/T5, 2026-12-04-cadgen101-in-app-run.md
 * P3/P4/P5), against the REAL modules (src compiled to test/.build) and a stub
 * backend that records what reached the wire.
 *
 *   Build:  npm run test:gates:build
 *   Run:    node test/pilot_plumbing.test.mjs
 *
 * Proves:
 *   (e1) a program chaining `$N.entity_id` after psketch_add_entity resolves,
 *        and the line reaches the backend on the points' ids;
 *   (e2) a wrong key still fails loudly, naming entity_id among the keys;
 *   (r1) part_rename with part_id renames the LIVE part (its uuid on the wire);
 *   (r2) a dead part_id is refused typed (part_not_live), nothing renamed;
 *   (r3) neither id → typed (missing_part_ref); both naming different parts →
 *        typed (part_ref_mismatch); object_uuid alone works as before;
 *   (r4) psketch_plane_from_face and plane_from_face take part_id the same way;
 *   (h1) each 429 code gets its own hint: the per-minute limiter says wait a
 *        few seconds and split long programs; the key budget says wait the
 *        seconds named; a bare 429 says neither;
 *   (a1) an arc given by {center,start,end} sends angles that reproduce both
 *        endpoints to 1e-12 (incl. the pilot's K2 numbers), and sends no
 *        endpoint fields the backend would ignore;
 *   (a2) ccw:false swaps the span, so the backend arc starts at the given end;
 *   (a3) inconsistent endpoints, a mixed form and start == end refuse typed,
 *        nothing sent; the point-uuid form passes through untouched.
 */

import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { pathToFileURL } from "node:url";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const SK = "cccccccc-3333-4333-8333-333333333333";
const UUID7 = "77777777-7777-4777-8777-777777777777";
const UUID8 = "88888888-8888-4888-8888-888888888888";
const PT = (n) => `eeeeeeee-0000-4000-8000-${String(n).padStart(12, "0")}`;

const wire = { lines: [], arcs: [], renames: [], planes: [], points: 0 };
let partsAnswer = null; // {status, body} for GET /api/agent/parts, or null = ok

const stub = http.createServer((req, res) => {
  const url = (req.url ?? "").split("?")[0];
  const send = (obj, status = 200) => {
    res.writeHead(status, { "Content-Type": "application/json" });
    res.end(typeof obj === "string" ? obj : JSON.stringify(obj));
  };
  let raw = "";
  req.on("data", (c) => (raw += c));
  req.on("end", () => {
    const body = raw.length ? JSON.parse(raw) : {};
    let m;
    if (req.method === "POST" && url === "/api/timeline/checkpoint") return send({ id: "cp", name: body.name });
    if (req.method === "POST" && url === "/api/blackboard/entries") return send({ id: "bb", text: body.text, author: "agent", createdAt: 0, updatedAt: 0 });
    if (req.method === "GET" && url === "/api/timeline/sessions") return send({ sessions: [], count: 0 });
    if (req.method === "POST" && url === "/api/csketch") return send({ id: SK });
    if (req.method === "POST" && url === `/api/csketch/${SK}/point`) {
      wire.points += 1;
      return send({ id: PT(wire.points) });
    }
    if (req.method === "POST" && url === `/api/csketch/${SK}/line`) {
      wire.lines.push(body);
      return send({ id: "line-1" });
    }
    if (req.method === "POST" && url === `/api/csketch/${SK}/arc`) {
      wire.arcs.push(body);
      return send({ id: `arc-${wire.arcs.length}` });
    }
    if (req.method === "GET" && url === "/api/scene/snapshot") {
      return send({
        objects: [
          { id: UUID7, analytical_geometry: { solid_id: 7 } },
          { id: UUID8, analytical_geometry: { solid_id: 8 } },
        ],
      });
    }
    if (req.method === "POST" && (m = url.match(/^\/api\/parts\/uuid\/([^/]+)\/name$/))) {
      wire.renames.push({ uuid: decodeURIComponent(m[1]), name: body.name });
      return send({ object_uuid: decodeURIComponent(m[1]), name: body.name });
    }
    if (req.method === "POST" && url === "/api/sketch/plane-from-face") {
      wire.planes.push(body);
      return send({ origin: [0, 0, 0], u_axis: [1, 0, 0], v_axis: [0, 1, 0] });
    }
    if (req.method === "GET" && url === "/api/agent/parts") {
      if (partsAnswer) return send(partsAnswer.body, partsAnswer.status);
      return send([{ id: 7 }, { id: 8 }]);
    }
    if (req.method === "GET" && url === "/api/document/units") return send({ unit: "mm" });
    send({});
  });
});
stub.listen(0, "127.0.0.1");
await once(stub, "listening");
process.env.ROSHERA_URL = `http://127.0.0.1:${stub.address().port}`;

const { buildTable } = await import(pathToFileURL(join(HERE, ".build", "surface.js")).href);
const table = buildTable();
const call = (name, args) => table.get(name).handler(args, {});
const firstJson = (r) => JSON.parse(r.content[0].text);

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

{
  const cp = await call("timeline_checkpoint", { name: "pilot plumbing proof — slot plate 120 x 40 x 6" });
  assert.notEqual(cp.isError, true, cp.content?.[0]?.text);
}

// ─── entity_id ──────────────────────────────────────────────────────────────

await check("(e1) $N.entity_id after psketch_add_entity resolves; the line lands on the points", async () => {
  const before = wire.lines.length;
  const r = await call("cad_program", {
    ops: [
      { tool: "psketch_begin", args: {} },
      { tool: "psketch_add_entity", args: { csketch_id: "$0.csketch_id", kind: "point", params: { x: 0, y: 0 } } },
      { tool: "psketch_add_entity", args: { csketch_id: "$0.csketch_id", kind: "point", params: { x: 10, y: 0 } } },
      {
        tool: "psketch_add_entity",
        args: { csketch_id: "$0.csketch_id", kind: "line", params: { start: "$1.entity_id", end: "$2.entity_id" } },
      },
    ],
  });
  const j = firstJson(r);
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  assert.equal(j.completed, 4);
  const line = wire.lines[before];
  assert.equal(line.start, PT(wire.points - 1));
  assert.equal(line.end, PT(wire.points));
  // the direct result carries both names, one value
  const direct = firstJson(await call("psketch_add_entity", { csketch_id: SK, kind: "point", params: { x: 1, y: 1 } }));
  assert.equal(direct.entity_id, direct.id);
});

await check("(e2) a wrong key still fails loudly, and names entity_id among the keys", async () => {
  const r = await call("cad_program", {
    ops: [
      { tool: "psketch_begin", args: {} },
      { tool: "psketch_add_entity", args: { csketch_id: "$0.csketch_id", kind: "point", params: { x: 0, y: 0 } } },
      { tool: "psketch_add_entity", args: { csketch_id: "$0.csketch_id", kind: "line", params: { start: "$1.entitty_id", end: "$1.id" } } },
    ],
  });
  const j = firstJson(r);
  assert.equal(r.isError, true);
  assert.equal(j.stopped_at, 2);
  assert.match(j.ops[2].error, /\$1\.entitty_id/);
  assert.match(j.ops[2].error, /available: id, entity_id/);
});

// ─── part_rename and the one-form id trap ───────────────────────────────────

await check("(r1) part_rename with part_id renames the live part", async () => {
  const n = wire.renames.length;
  const r = await call("part_rename", { part_id: 7, name: "piston body" });
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  assert.deepEqual(wire.renames.slice(n), [{ uuid: UUID7, name: "piston body" }]);
});

await check("(r2) a dead part_id is refused typed; nothing is renamed", async () => {
  const n = wire.renames.length;
  const r = await call("part_rename", { part_id: 42, name: "ghost" });
  assert.equal(r.isError, true);
  assert.equal(r.structuredContent.error_code, "part_not_live");
  assert.match(r.structuredContent.reason, /part_id \(integer part_id, list_parts\) or object_uuid/);
  assert.match(r.structuredContent.reason, /part_id 42 names no live solid/);
  assert.equal(wire.renames.length, n);
});

await check("(r3) neither id, or two ids naming different parts, refuse typed; object_uuid alone works", async () => {
  const n = wire.renames.length;
  const none = await call("part_rename", { name: "x" });
  assert.equal(none.isError, true);
  assert.equal(none.structuredContent.error_code, "missing_part_ref");
  assert.match(none.structuredContent.reason, /part_id .* or object_uuid/);
  const clash = await call("part_rename", { part_id: 7, object_uuid: UUID8, name: "x" });
  assert.equal(clash.isError, true);
  assert.equal(clash.structuredContent.error_code, "part_ref_mismatch");
  assert.equal(wire.renames.length, n, "nothing renamed by either");
  const agree = await call("part_rename", { part_id: 8, object_uuid: UUID8, name: "liner" });
  assert.notEqual(agree.isError, true, agree.content?.[0]?.text);
  const byUuid = await call("part_rename", { object_uuid: UUID7, name: "piston" });
  assert.notEqual(byUuid.isError, true, byUuid.content?.[0]?.text);
  assert.deepEqual(wire.renames.slice(n), [
    { uuid: UUID8, name: "liner" },
    { uuid: UUID7, name: "piston" },
  ]);
});

await check("(r4) psketch_plane_from_face and plane_from_face take part_id", async () => {
  const n = wire.planes.length;
  const a = await call("psketch_plane_from_face", { part_id: 7, face_id: 3 });
  assert.notEqual(a.isError, true, a.content?.[0]?.text);
  const b = await call("plane_from_face", { part_id: 8, face_id: 2 });
  assert.notEqual(b.isError, true, b.content?.[0]?.text);
  assert.deepEqual(wire.planes.slice(n), [
    { object_id: UUID7, face_id: 3 },
    { object_id: UUID8, face_id: 2 },
  ]);
  const dead = await call("psketch_plane_from_face", { part_id: 99, face_id: 3 });
  assert.equal(dead.structuredContent?.error_code, "part_not_live");
  assert.equal(wire.planes.length, n + 2);
});

// ─── the two 429s ───────────────────────────────────────────────────────────

const hintFor = async (status, body) => {
  partsAnswer = { status, body };
  try {
    const r = await call("list_parts", {});
    assert.equal(r.isError, true);
    const text = r.content[0].text;
    const i = text.indexOf("HINT: ");
    assert.ok(i >= 0, `a hint is given: ${text}`);
    return text.slice(i + 6);
  } finally {
    partsAnswer = null;
  }
};

await check("(h1) each 429 code gets its own hint", async () => {
  const perMinute = await hintFor(429, { error: "Rate limit exceeded", code: "RATE_LIMIT_EXCEEDED", status: 429 });
  const keyBudget = await hintFor(429, {
    error: "This API key has used its 1000 requests per 3600 s (counted over a sliding window); retry in 42 s. The key itself is valid.",
    code: "API_KEY_RATE_LIMITED",
    status: 429,
  });
  const bare = await hintFor(429, "too many");
  assert.match(perMinute, /wait a few seconds/i);
  assert.match(perMinute, /split a very long program/i);
  assert.doesNotMatch(perMinute, /seconds the message names/);
  assert.match(keyBudget, /wait the seconds the message names/);
  assert.doesNotMatch(keyBudget, /split/);
  assert.notEqual(perMinute, keyBudget);
  assert.notEqual(bare, perMinute);
  assert.notEqual(bare, keyBudget);
  assert.match(bare, /without saying which limit/);
});

// ─── arcs by endpoints ──────────────────────────────────────────────────────

const ends = (b) => ({
  s: [b.cx + b.radius * Math.cos(b.start_angle), b.cy + b.radius * Math.sin(b.start_angle)],
  e: [b.cx + b.radius * Math.cos(b.end_angle), b.cy + b.radius * Math.sin(b.end_angle)],
});
const near = (p, q, tol, what) =>
  assert.ok(Math.abs(p[0] - q[0]) <= tol && Math.abs(p[1] - q[1]) <= tol, `${what}: ${p} vs ${q} (tol ${tol})`);

await check("(a1) an arc by endpoints sends angles that reproduce both endpoints to 1e-12", async () => {
  for (const [center, start, end] of [
    [[10, 20], [13, 24], [6, 23]],
    // the pilot's K2 loop: r100 arc between the flats at y = ±54
    [[0, 0], [84.1665, -54], [84.1665, 54]],
    [[0, 0], [-84.1665, 54], [-84.1665, -54]],
  ]) {
    const n = wire.arcs.length;
    const r = await call("psketch_add_entity", { csketch_id: SK, kind: "arc", params: { center, start, end } });
    assert.notEqual(r.isError, true, r.content?.[0]?.text);
    const b = wire.arcs[n];
    assert.deepEqual(Object.keys(b).sort(), ["cx", "cy", "end_angle", "radius", "start_angle"], "only the fields the backend reads");
    const got = ends(b);
    near(got.s, start, 1e-12, "start");
    near(got.e, end, 1e-12, "end");
    const j = firstJson(r);
    assert.equal(j.entity_id, j.id);
    assert.equal(j.arc.starts_at, "start");
  }
});

await check("(a2) ccw:false swaps the span: the backend arc starts at the given end", async () => {
  const n = wire.arcs.length;
  const r = await call("psketch_add_entity", {
    csketch_id: SK,
    kind: "arc",
    params: { center: [10, 20], start: [13, 24], end: [6, 23], ccw: false },
  });
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  const got = ends(wire.arcs[n]);
  near(got.s, [6, 23], 1e-12, "backend start = given end");
  near(got.e, [13, 24], 1e-12, "backend end = given start");
  assert.equal(firstJson(r).arc.starts_at, "end");
});

await check("(a3) bad endpoint arcs refuse typed and send nothing; the point-uuid form passes through", async () => {
  const n = wire.arcs.length;
  for (const params of [
    { center: [10, 20], start: [13, 24], end: [6.001, 23] }, // |end-center| != |start-center|
    { center: [10, 20], start: [13, 24], end: [6, 23], cx: 10 }, // mixed forms
    { center: [10, 20], start: [13, 24], end: [13, 24] }, // start == end
    { center: [10, 20], start: [10, 20], end: [6, 23] }, // start on the center
    { center: [10, 20], start: PT(1), end: PT(2) }, // uuids with a center
  ]) {
    const r = await call("psketch_add_entity", { csketch_id: SK, kind: "arc", params });
    assert.equal(r.isError, true, `refused: ${JSON.stringify(params)}`);
    assert.equal(r.structuredContent.error_code, "invalid_parameter");
  }
  assert.equal(wire.arcs.length, n, "no refused arc reached the backend");
  const onPoints = { start: PT(1), end: PT(2), radius: 5, ccw: true };
  const ok = await call("psketch_add_entity", { csketch_id: SK, kind: "arc", params: onPoints });
  assert.notEqual(ok.isError, true, ok.content?.[0]?.text);
  assert.deepEqual(wire.arcs[n], onPoints, "the point-uuid form reaches the backend unchanged");
});

stub.close();
console.log(`\npilot_plumbing: ${passed} passed, ${failed} failed`);
if (failed > 0) process.exit(1);
