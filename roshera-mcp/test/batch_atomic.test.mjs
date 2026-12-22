/**
 * A batch tool that stops takes everything it did back (12-22, CADGenBench
 * run 101: 28 stray bodies).
 *
 * `boolean_many` left a base with half its cuts; `drill_pattern` makes every
 * bore cylinder first, so a halt at hole 1 of 4 left three cylinders standing
 * in the part. The stub keeps the bodies and the event log the way the server
 * does — one request is one action, undo moves the applied head over a whole
 * action — so "as before" is checked against the BODIES, never the wording.
 *
 *   Build:  npm run test:gates:build
 *   Run:    node test/batch_atomic.test.mjs
 *
 * Proves:
 *   (b1) a halted boolean_many leaves the bodies as before, says so, and names
 *        no id of a body that is gone;
 *   (b2) a boolean refused at step 2 takes step 1 back, and keeps the server's
 *        own typed error;
 *   (b3) a drill_pattern halted at its first hole leaves no bore cylinder;
 *   (b4) a bore that misses leaves no bore cylinder either;
 *   (b5) an unsound step accepted with acknowledge_unsound is kept;
 *   (b6) an undo the server refuses is reported as NOT undone, with what stays;
 *   (b7) inside an atomic program the program does the undoing, once;
 *   (b8) a timeline that cannot be read starts nothing;
 *   (b9) an undone halt is not unverified work the next checkpoint waits for.
 */

import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { pathToFileURL } from "node:url";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const U = (n) => `aaaaaaaa-0000-4000-8000-${String(n).padStart(12, "0")}`;

// ─── The modelled document ──────────────────────────────────────────────────

/** One action per request; `bodies` is the scene after it (uuid -> part id). */
let actions = [];
let head = 0;
let seq = 0;
let base = new Map();
let nextId = 0;
let undos = 0;
let opsReached = 0;
/** Per-test behaviour: which boolean (1-based) is unsound or refused. */
let plan = {};
let booleans = 0;

const bodies = () => (head === 0 ? base : actions[head - 1].bodies);
function act(kind, change) {
  actions = actions.slice(0, head);
  const next = new Map(bodies());
  const out = change(next);
  actions.push({ kind, bodies: next, id: `evt-${++seq}`, seq });
  head = actions.length;
  return out;
}
function reset(uuids, p = {}) {
  actions = [];
  head = 0;
  base = new Map(uuids.map((u) => [u, ++nextId]));
  plan = p;
  booleans = 0;
  undos = 0;
  opsReached = 0;
}
const scene = () => [...bodies()].map(([u, id]) => `${u}#${id}`).sort();

const stub = http.createServer((req, res) => {
  const [url, qs] = (req.url ?? "").split("?");
  const send = (obj, status = 200) => {
    res.writeHead(status, { "Content-Type": "application/json" });
    res.end(JSON.stringify(obj));
  };
  let raw = "";
  req.on("data", (c) => (raw += c));
  req.on("end", () => {
    const body = raw.length ? JSON.parse(raw) : {};
    const verdict = (sound) => ({
      sound,
      brep_valid: true,
      watertight: sound,
      open_edges: sound ? 0 : 3,
      verdict: sound ? "SOUND" : "UNSOUND",
      cert: { sound, brep_valid: true, watertight: sound },
    });
    if (url === "/api/timeline/checkpoint") return send({ id: "cp", name: body.name, branch: "main" });
    if (url === "/api/timeline/sessions") {
      if (plan.unreadable) return send({ error: "store down" }, 500);
      return send({ sessions: actions.length ? [{ kind: "live", branch_id: "main" }] : [] });
    }
    if (url === "/api/timeline/history/main") {
      const start = Number(new URLSearchParams(qs).get("start") ?? 0);
      return send(
        actions.filter((a) => a.seq >= start).map((a) => ({ id: a.id, sequence_number: a.seq, operation_type: a.kind })),
      );
    }
    if (url === "/api/timeline/undo") {
      if (plan.refuseUndoAfter === undos) return send({ success: false, message: "the history moved" });
      if (head === 0) return send({ success: false, message: "Nothing to undo" });
      undos += 1;
      head -= 1;
      return send({ success: true, event_id: actions[head].id, event_ids: [actions[head].id] });
    }
    if (url === "/api/geometry/box" || url === "/api/geometry/cylinder") {
      opsReached += 1;
      const uuid = U(1000 + ++nextId);
      const id = act("create", (b) => {
        b.set(uuid, ++nextId);
        return b.get(uuid);
      });
      return send({ object: { id: uuid }, solid_id: id, sequence: seq, perception: verdict(true) });
    }
    if (url === "/api/geometry/boolean") {
      opsReached += 1;
      booleans += 1;
      if (plan.refuseAt === booleans) {
        return send(
          { success: false, error: "difference removed nothing", error_code: "boolean_disjoint", retryable: false },
          400,
        );
      }
      const id = act("boolean", (b) => {
        b.delete(body.object_b);
        b.set(body.object_a, ++nextId);
        return b.get(body.object_a);
      });
      return send({ object: { id: body.object_a }, solid_id: id, sequence: seq, perception: verdict(plan.unsoundAt !== booleans) });
    }
    if (url === "/api/scene/snapshot") {
      return send({ objects: [...bodies()].map(([u, id]) => ({ id: u, analytical_geometry: { solid_id: id } })) });
    }
    if (url === "/api/agent/parts") return send([...bodies()].map(([, id]) => ({ id })));
    if (/\/perception$/.test(url)) return send(verdict(true));
    if (/^\/api\/agent\/parts\/\d+$/.test(url)) {
      return send({ topology: { face_count: 6 }, volume: 1, location: { center_world: [0, 0, 0], dimensions_world: [1, 1, 1] } });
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
const json = (r) => JSON.parse(r.content[0].text);

let failed = 0;
async function check(label, fn) {
  resetSessionGates();
  const cp = await call("timeline_checkpoint", { name: `batch proof — ${label.slice(0, 40)} D6 bores`, branch: "main" });
  try {
    assert.notEqual(cp.isError, true, cp.content?.[0]?.text);
    await fn();
    console.log(`  ok - ${label}`);
  } catch (e) {
    failed += 1;
    console.log(`  not ok - ${label}\n      ${String(e?.message ?? e).split("\n").join("\n      ")}`);
  }
}

const many = (extra = {}) => ({ op: "difference", base: U(1), tools: [U(2), U(3), U(4)], ...extra });
const drill = (extra = {}) => ({
  object: U(1), plane: "xy", cx: 0, cy: 0, z_offset: -1, start_angle_deg: 0, count: 4, ring_r: 20, hole_r: 3, depth: 20, ...extra,
});

await check("(b1) a halted boolean_many leaves the bodies as before", async () => {
  reset([U(1), U(2), U(3), U(4)], { unsoundAt: 2 });
  const before = scene();
  const r = await call("boolean_many", many());
  assert.equal(r.isError, true);
  const j = json(r);
  assert.match(j.halted, /step 2 .* UNSOUND/);
  assert.equal(j.rolled_back, true, r.content[0].text);
  assert.equal(j.part_id, undefined, "the halted result's id names nothing now");
  assert.deepEqual(scene(), before);
});

await check("(b2) a boolean refused at step 2 takes step 1 back and keeps the typed error", async () => {
  reset([U(1), U(2), U(3), U(4)], { refuseAt: 2 });
  const before = scene();
  const r = await call("boolean_many", many());
  assert.equal(r.isError, true);
  assert.equal(r.structuredContent?.error_code, "boolean_disjoint");
  assert.equal(r.structuredContent?.rolled_back, true);
  assert.deepEqual(scene(), before);
});

await check("(b3) a drill_pattern halted at hole 1 leaves no bore cylinder", async () => {
  reset([U(1)], { unsoundAt: 1 });
  const before = scene();
  const r = await call("drill_pattern", drill());
  assert.equal(r.isError, true);
  assert.equal(json(r).rolled_back, true, r.content[0].text);
  assert.deepEqual(scene(), before);
});

await check("(b4) a bore that misses leaves no bore cylinder", async () => {
  reset([U(1)], { refuseAt: 3 });
  const before = scene();
  const r = await call("drill_pattern", drill());
  assert.equal(r.isError, true);
  assert.match(r.content[0].text, /hole 3\/4/);
  assert.deepEqual(scene(), before);
});

await check("(b5) an unsound step the caller accepted is kept", async () => {
  reset([U(1), U(2), U(3), U(4)], { unsoundAt: 1 });
  const r = await call("boolean_many", many({ acknowledge_unsound: true }));
  assert.equal(json(r).rolled_back, undefined);
  assert.equal(typeof json(r).part_id, "number", "the kept result is named");
  assert.equal(undos, 0);
  assert.equal(head, 1, "its step stays");
});

await check("(b6) an undo the server refuses is reported, with what stays", async () => {
  reset([U(1), U(2), U(3), U(4)], { unsoundAt: 3, refuseUndoAfter: 1 });
  const j = json(await call("boolean_many", many()));
  assert.equal(j.rolled_back, false);
  assert.match(j.rollback, /NOT fully undone: .*history moved/);
  assert.match(j.rollback, /Still applied: \d+ boolean, \d+ boolean/);
  assert.equal(typeof j.part_id, "number");
});

await check("(b7) inside an atomic program the program undoes it, once", async () => {
  reset([U(1), U(2), U(3), U(4)], { unsoundAt: 2 });
  const before = scene();
  const r = await call("cad_program", {
    name: "box then cuts",
    ops: [
      { tool: "create_box", args: { width: 5, depth: 5, height: 5 } },
      { tool: "boolean_many", args: many() },
    ],
  });
  const j = json(r);
  assert.equal(j.rollback?.complete, true, r.content[0].text);
  assert.equal(j.rollback?.events_undone, 3);
  assert.equal(undos, 3);
  assert.deepEqual(scene(), before);
});

await check("(b8) a timeline that cannot be read starts nothing", async () => {
  reset([U(1), U(2), U(3), U(4)], { unreadable: true });
  const r = await call("drill_pattern", drill());
  assert.equal(r.isError, true);
  assert.match(r.content[0].text, /nothing was run/);
  assert.equal(opsReached, 0);
});

await check("(b9) an undone halt is not work the next checkpoint waits for", async () => {
  reset([U(1), U(2), U(3), U(4)], { unsoundAt: 1 });
  await call("boolean_many", many());
  const close = await call("timeline_checkpoint", { name: "next feature — chamfer 1 x 45 on the top edges", branch: "main" });
  // The server still counts the undone steps; the gate says they were rolled
  // back rather than asking to verify a body that is gone.
  assert.doesNotMatch(close.content[0].text, /"unverified_operations"/, close.content[0].text);
});

stub.close();
console.log(failed ? `\n${failed} FAILED` : "\nall passed");
process.exit(failed ? 1 : 0);
