/**
 * cad_program is ATOMIC by default (pilot 2026-12-04, P2).
 *
 * A program stopped at its first failing op and left the earlier ops live;
 * agents then wiped the whole document with clear_parts 13 times. Now an
 * atomic program (the default) undoes exactly the timeline events it recorded,
 * through the server's existing history API, and says so; `atomic: false`
 * keeps the old behaviour and its note.
 *
 * The stub backend MODELS the event log the way timeline-engine does:
 * global sequence numbers, an applied head that undo/redo move, a redo tail
 * that a new append discards, history served with the redo tail included.
 * "As before" is checked against that state, never against the note's words.
 *
 *   Build:  npm run test:gates:build
 *   Run:    node test/program_atomic.test.mjs
 *
 * Proves:
 *   (a1) an atomic program whose third op fails leaves the document's applied
 *        events exactly as before, and its result says it rolled back 2 ops;
 *   (a2) atomic:false keeps the two ops' events applied and says "No rollback";
 *   (a3) an undo the server refuses stops the rollback: typed, INCOMPLETE,
 *        names what it did not undo, never claims "as before";
 *   (a4) an undo that steps over an event the program did not record (another
 *        client undid one of ours meanwhile) is put back with a redo, and the
 *        rollback stops there, INCOMPLETE;
 *   (a5) when the baseline cannot be read, NOTHING runs;
 *   (a6) an atomic program refuses a timeline-moving op up front; atomic:false
 *        lets it through to validation;
 *   (a7) a program of reads takes no baseline (no timeline traffic);
 *   (a8) when the failing op only timed out client-side, the rollback still
 *        undoes what it found but never claims "as before" — the server may
 *        finish the op and record its event afterwards (and the stub does).
 */

import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { pathToFileURL } from "node:url";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

// ─── The modelled timeline ──────────────────────────────────────────────────

const tl = {
  /** Every event on main, ascending sequence: {id, sequence_number, operation_type}. */
  events: [],
  /** Applied count (the document's applied head). */
  head: 0,
  nextSeq: 1,
  /** Behaviour switches for a single test. */
  refuseUndoAfter: null, // refuse the undo once this many have succeeded
  foreignUndoOnFail: false, // another client undoes one event when the failing op arrives
  sessionsFail: false,
  /** One request = one action (the server since 2026-12-12): a box records
   *  its create and its placement, and one undo/redo moves over both. */
  actions: false,
};
let calls = []; // every timeline-route call, for asserting traffic
let undoCount = 0;
let foreignN = 0;
/** The client's per-request budget, and how late the slow op answers. */
const CLIENT_TIMEOUT_MS = 1000;
const LATE_MS = 1600;
let lateLanded = null;
/** Every checkpoint body that reached the backend (gate 6 checks). */
const checkpointBodies = [];

function append(operation_type, action = null) {
  // A new operation after an undo discards the redo tail (timeline.rs append_internal).
  tl.events = tl.events.slice(0, tl.head);
  const e = { id: `evt-${tl.nextSeq}`, sequence_number: tl.nextSeq, operation_type, action };
  tl.nextSeq += 1;
  tl.events.push(e);
  tl.head = tl.events.length;
  return e;
}
const applied = () => tl.events.slice(0, tl.head).map((e) => e.id);

function reset(preexisting = 2) {
  tl.events = [];
  tl.head = 0;
  tl.nextSeq = 1;
  tl.refuseUndoAfter = null;
  tl.foreignUndoOnFail = false;
  tl.sessionsFail = false;
  tl.actions = false;
  calls = [];
  undoCount = 0;
  for (let i = 0; i < preexisting; i++) append("create_box");
}

let boxPosts = 0;
const UUID = (n) => `aaaaaaaa-0000-4000-8000-${String(n).padStart(12, "0")}`;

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
    if (url.startsWith("/api/timeline/") && url !== "/api/timeline/checkpoint") {
      calls.push(`${req.method} ${url}`);
    }
    if (req.method === "POST" && url === "/api/timeline/checkpoint") {
      checkpointBodies.push(body);
      return send({ id: "cp", name: body.name, branch: "main" });
    }
    if (req.method === "POST" && url === "/api/blackboard/entries") {
      return send({ id: "bb", text: body.text, author: "agent", createdAt: 0, updatedAt: 0 });
    }
    if (req.method === "POST" && url === "/api/geometry/box") {
      boxPosts++;
      if (body.width === 77) {
        // The server finishes this op AFTER the client stopped waiting: its
        // event lands late, as a slow kernel op's would.
        setTimeout(() => {
          const e = append("create_box");
          lateLanded = e.id;
          try {
            send({ solid_id: e.sequence_number, object: { id: UUID(e.sequence_number) }, perception: { sound: true } });
          } catch {
            /* the client hung up; the event stands */
          }
        }, LATE_MS);
        return;
      }
      if (body.width === 99) {
        if (tl.foreignUndoOnFail && tl.head > 0) tl.head -= 1; // another client's undo
        return send({ error: "kernel refused: width 99 is out of the envelope", error_code: "invalid_parameter", retryable: false }, 400);
      }
      const action = tl.actions ? `act-${tl.nextSeq}` : null;
      const e = append("create_box", action);
      if (tl.actions) append("transform_solid", action);
      return send({
        solid_id: e.sequence_number,
        object: { id: UUID(e.sequence_number) },
        stats: { triangle_count: 12 },
        perception: { sound: true },
      });
    }
    if (req.method === "GET" && url === "/api/timeline/sessions") {
      if (tl.sessionsFail) return send({ error: "store unavailable" }, 500);
      const sessions = tl.events.length
        ? [{ session_id: "live-main", branch_id: "main", kind: "live", event_index: tl.events.length, branch_event_count: tl.events.length }]
        : [];
      return send({ sessions, count: sessions.length });
    }
    let m;
    if (req.method === "GET" && (m = url.match(/^\/api\/timeline\/history\/([^/]+)$/))) {
      const p = new URLSearchParams(qs ?? "");
      const start = Number(p.get("start") ?? 0);
      const limit = Number(p.get("limit") ?? 100);
      // Served WITH the redo tail, as get_history does.
      return send(tl.events.filter((e) => e.sequence_number >= start).slice(0, limit));
    }
    if (req.method === "POST" && url === "/api/timeline/undo") {
      if (tl.refuseUndoAfter !== null && undoCount >= tl.refuseUndoAfter) {
        return send({ success: false, message: "branch main cannot be rebuilt into the live model", error_code: "replay_refused" });
      }
      if (tl.head === 0) return send({ success: false, message: "Nothing to undo - at beginning of timeline", can_undo: false });
      undoCount++;
      const top = tl.head;
      tl.head -= 1;
      if (tl.actions) {
        const act = tl.events[tl.head].action;
        while (act && tl.head > 0 && tl.events[tl.head - 1].action === act) tl.head -= 1;
        const moved = tl.events.slice(tl.head, top).map((e) => e.id);
        return send({ success: true, event_id: moved[0], event_ids: moved, model_reconciled: true });
      }
      return send({ success: true, event_id: tl.events[tl.head].id, model_reconciled: true });
    }
    if (req.method === "POST" && url === "/api/timeline/redo") {
      if (tl.head >= tl.events.length) return send({ success: false, message: "Nothing to redo" });
      tl.head += 1;
      return send({ success: true, event_id: tl.events[tl.head - 1].id });
    }
    if (req.method === "GET" && /^\/api\/agent\/parts\/\d+$/.test(url)) {
      return send({ id: 1, topology: { face_count: 6 }, volume: 1000, location: { center_world: [0, 0, 0], dimensions_world: [10, 10, 10] } });
    }
    if (req.method === "GET" && url === "/api/agent/parts") return send([{ id: 1 }]);
    if (req.method === "GET" && url === "/api/document/units") return send({ unit: "mm" });
    send({});
  });
});
stub.listen(0, "127.0.0.1");
await once(stub, "listening");
process.env.ROSHERA_URL = `http://127.0.0.1:${stub.address().port}`;
// Read at core.js module load, like ROSHERA_URL: short, so (a8) can time out.
process.env.ROSHERA_MCP_TIMEOUT_MS = String(CLIENT_TIMEOUT_MS);

const { buildTable } = await import(pathToFileURL(join(HERE, ".build", "surface.js")).href);
const { resetSessionGates } = await import(pathToFileURL(join(HERE, ".build", "gates.js")).href);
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

async function openIntent() {
  resetSessionGates();
  const name = `atomic proof ${foreignN++} — plate 100 x 60 x 8`;
  const cp = await call("timeline_checkpoint", { name, branch: "main" });
  assert.notEqual(cp.isError, true, `checkpoint must open: ${cp.content?.[0]?.text}`);
  return name;
}

const box = (w) => ({ tool: "create_box", args: { width: w, depth: 10, height: 5 } });
const program = (extra = {}) => ({ name: "three boxes", ops: [box(10), box(20), box(99), box(30)], ...extra });

await check("(a1) an atomic program whose third op fails leaves the document as before, and says so", async () => {
  reset();
  await openIntent();
  const before = applied();
  const b0 = boxPosts;
  const r = await call("cad_program", program());
  const j = firstJson(r);
  assert.equal(boxPosts - b0, 3, "ops 0-2 reached the backend; op 3 never ran");
  assert.deepEqual(applied(), before, "the applied events are exactly the pre-program ones");
  assert.equal(r.isError, true);
  assert.equal(j.atomic, true);
  assert.equal(j.stopped_at, 2);
  assert.equal(j.completed, 2);
  assert.equal(j.rollback.complete, true);
  assert.equal(j.rollback.events_found, 2);
  assert.equal(j.rollback.events_undone, 2);
  assert.deepEqual(j.rollback.undone.map((e) => e.sequence), [4, 3], "newest first, exactly the program's");
  assert.match(j.note, /Rolled back 2 op\(s\); the document is as it was before the program/);
});

await check("(a1b) one undo per ACTION: a box's two steps come off together and are both counted", async () => {
  reset();
  tl.actions = true;
  await openIntent();
  const before = applied();
  const r = await call("cad_program", program());
  const j = firstJson(r);
  assert.deepEqual(applied(), before, "the applied events are exactly the pre-program ones");
  assert.equal(j.rollback.complete, true, JSON.stringify(j.rollback));
  assert.equal(j.rollback.events_found, 4, "two boxes, two steps each");
  assert.equal(j.rollback.events_undone, 4);
  assert.equal(calls.filter((c) => c.includes("/undo")).length, 2, "one undo per box");
  assert.ok(!calls.some((c) => c.includes("/redo")), "nothing foreign was stepped over");
});

await check("(a2) atomic:false keeps the completed ops applied and its note", async () => {
  reset();
  await openIntent();
  const before = applied();
  const r = await call("cad_program", program({ atomic: false }));
  const j = firstJson(r);
  assert.deepEqual(applied(), [...before, "evt-3", "evt-4"], "both completed ops' events stay applied");
  assert.equal(j.atomic, false);
  assert.equal(j.rollback, undefined);
  assert.match(j.note, /No rollback: the first 2 op\(s\) are applied and live/);
  assert.ok(!calls.some((c) => c.includes("/undo")), "no undo was sent");
  assert.ok(!calls.some((c) => c.includes("/sessions")), "no baseline was read");
});

await check("(a3) a refused undo stops the rollback: typed, incomplete, never 'as before'", async () => {
  reset();
  tl.refuseUndoAfter = 1;
  await openIntent();
  const r = await call("cad_program", program());
  const j = firstJson(r);
  assert.equal(r.isError, true);
  assert.equal(j.rollback.complete, false);
  assert.equal(j.rollback.events_undone, 1);
  assert.deepEqual(j.rollback.remaining.map((e) => e.sequence), [3]);
  assert.match(j.rollback.reason, /refused the undo: branch main cannot be rebuilt/);
  assert.match(j.note, /ROLLBACK INCOMPLETE/);
  assert.match(j.note, /NOT as it was before the program/);
  assert.doesNotMatch(j.note, /the document is as it was before/);
  assert.deepEqual(applied(), ["evt-1", "evt-2", "evt-3"], "the stub agrees: one program event is still applied");
});

await check("(a4) an undo that steps over a foreign event is redone and stops the rollback", async () => {
  reset();
  tl.foreignUndoOnFail = true;
  await openIntent();
  const r = await call("cad_program", program());
  const j = firstJson(r);
  assert.equal(j.rollback.complete, false);
  assert.equal(j.rollback.events_undone, 1, "only evt-3 was the program's to undo");
  assert.match(j.rollback.reason, /stepped over event evt-2, which the program did not record/);
  assert.match(j.rollback.reason, /it was redone/);
  assert.deepEqual(applied(), ["evt-1", "evt-2"], "the pre-program event was put back");
  assert.match(j.note, /ROLLBACK INCOMPLETE/);
});

await check("(a5) when the baseline cannot be read, nothing runs", async () => {
  reset();
  tl.sessionsFail = true;
  await openIntent();
  const b0 = boxPosts;
  const r = await call("cad_program", program());
  const j = firstJson(r);
  assert.equal(r.isError, true);
  assert.equal(j.error_code, "atomic_baseline_unavailable");
  assert.equal(j.executed, 0);
  assert.equal(boxPosts, b0, "no op reached the backend");
  assert.match(j.hint, /atomic: false/);
});

await check("(a6) an atomic program refuses a timeline-moving op up front", async () => {
  reset();
  await openIntent();
  const r = await call("cad_program", { ops: [box(10), { tool: "timeline_undo" }] });
  const j = firstJson(r);
  assert.equal(j.stage, "validation");
  assert.equal(j.executed, 0);
  assert.match(j.errors[0].reason, /moves the timeline itself/);
  const r2 = await call("cad_program", { atomic: false, ops: [{ tool: "timeline_undo" }, { tool: "create_box", args: {} }] });
  const j2 = firstJson(r2);
  assert.equal(j2.stage, "validation");
  assert.ok(!j2.errors.some((e) => e.tool === "timeline_undo"), "atomic:false lets timeline_undo through");
});

await check("(a7) a program of reads takes no baseline", async () => {
  reset();
  await openIntent();
  calls = [];
  const r = await call("cad_program", { ops: [{ tool: "list_parts" }] });
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  assert.ok(!calls.some((c) => c.includes("/sessions") || c.includes("/history")), `no timeline traffic: ${calls}`);
});

await check("(a8) a failing op the client merely stopped waiting for never yields 'as before'", async () => {
  reset();
  lateLanded = null;
  await openIntent();
  const r = await call("cad_program", { ops: [box(10), box(20), box(77), box(30)] });
  const j = firstJson(r);
  assert.equal(j.stopped_at, 2);
  assert.match(j.ops[2].error, /timed out after/);
  assert.equal(j.rollback.events_undone, 2, "what it found, it still undid");
  assert.equal(j.rollback.complete, false);
  assert.match(j.rollback.reason, /client stopped waiting/);
  assert.doesNotMatch(j.note, /the document is as it was before/);
  assert.match(j.note, /NOT as it was before the program/);
  // ...and the hazard is real: the late op's event lands after the rollback.
  await new Promise((done) => setTimeout(done, LATE_MS));
  assert.ok(lateLanded, "the slow op finished on the server");
  assert.deepEqual(applied(), ["evt-1", "evt-2", lateLanded]);
});

// ─── Gate 6 follows the document after a rollback ───────────────────────────

const gate6 = (r) => {
  try {
    return JSON.parse(r.content[0].text);
  } catch {
    return {};
  }
};

await check("(a9) after a complete rollback, the undone work is not unverified work; the server's residue is named, and skip_verification reaches it", async () => {
  reset();
  await openIntent();
  await call("cad_program", program());
  const next = await call("timeline_checkpoint", { name: "atomic proof — next feature, 4 x M6 on PCD 60" });
  const j = gate6(next);
  assert.equal(next.isError, true, "the server would refuse it, so gate 6 says so first");
  assert.equal(j.gate, "verification_scope");
  assert.equal(j.unverified_count, undefined, "no unverified work in the document");
  assert.equal(j.rolled_back_count, 2, "the server still counts the two undone boxes");
  assert.deepEqual(j.rolled_back_operations, ["create_box"]);
  const n = checkpointBodies.length;
  const skipped = await call("timeline_checkpoint", {
    name: "atomic proof — next feature, 4 x M6 on PCD 60",
    skip_verification: true,
  });
  assert.notEqual(skipped.isError, true, skipped.content?.[0]?.text);
  assert.equal(checkpointBodies[n]?.skip_verification, true, "the escape reached the server, which needs it");
});

await check("(a10) work unverified BEFORE the program stays counted after the rollback — and only that", async () => {
  reset();
  await openIntent();
  // One op through a program with atomic:false: the same dispatch, schema
  // defaults applied, and its work stays.
  const direct = await call("cad_program", { atomic: false, ops: [box(5)] });
  assert.notEqual(direct.isError, true, direct.content?.[0]?.text);
  await call("cad_program", program());
  const next = await call("timeline_checkpoint", { name: "atomic proof — next feature, slot 20 x 6" });
  const j = gate6(next);
  assert.equal(j.gate, "verification_scope");
  assert.equal(j.unverified_count, 1, "the direct box, not the two undone ones");
});

await check("(a11) an INCOMPLETE rollback leaves the work it did not undo counted", async () => {
  reset();
  tl.refuseUndoAfter = 1;
  await openIntent();
  await call("cad_program", program());
  const next = await call("timeline_checkpoint", { name: "atomic proof — next feature, fillet R2 all round" });
  const j = gate6(next);
  assert.equal(j.gate, "verification_scope");
  assert.equal(j.unverified_count, 2, "both boxes the program ran stay unverified");
});

await check("(a12) a verify_part settles the server residue as it settles the server's record", async () => {
  reset();
  await openIntent();
  await call("cad_program", program());
  const v = await call("verify_part", { part_id: 1 });
  assert.notEqual(v.isError, true, v.content?.[0]?.text);
  const next = await call("timeline_checkpoint", { name: "atomic proof — next feature, chamfer 1 x 45" });
  assert.notEqual(next.isError, true, next.content?.[0]?.text);
});

await check("(a13) a program that opened its own intent: nothing under it survives, and the server residue starts at that checkpoint", async () => {
  reset();
  await openIntent();
  // Unverified work BEFORE the program, under the outer intent.
  await call("cad_program", { atomic: false, ops: [box(5)] });
  const r = await call("cad_program", {
    ops: [
      box(10),
      { tool: "timeline_checkpoint", args: { name: "atomic proof — inner feature, boss D20 x 15", skip_verification: true } },
      box(20),
      box(99),
    ],
  });
  const j = firstJson(r);
  assert.equal(j.rollback.complete, true, j.note);
  assert.match(j.note, /op 1 timeline_checkpoint \(the checkpoint and its notebook line\)/, "the checkpoint is named as kept");
  const next = await call("timeline_checkpoint", { name: "atomic proof — after the inner feature, slot 10 x 4" });
  const g = gate6(next);
  assert.equal(g.gate, "verification_scope");
  assert.equal(g.unverified_count, undefined, "the inner intent owns no surviving work (the outer box is not its)");
  assert.equal(g.rolled_back_count, 1, "the server counts only the box after the inner checkpoint");
});

await check("(a14) an intent re-opened inside the program under the SAME name is still a new intent (it is told apart by when it opened)", async () => {
  reset();
  const outer = await openIntent();
  await call("cad_program", { atomic: false, ops: [box(5)] });
  await call("cad_program", {
    ops: [
      { tool: "timeline_checkpoint", args: { name: outer, skip_verification: true } },
      box(20),
      box(99),
    ],
  });
  const g = gate6(await call("timeline_checkpoint", { name: "atomic proof — after the re-opened intent, hole D8" }));
  assert.equal(g.unverified_count, undefined, "the outer intent's box is not the re-opened intent's work");
  assert.equal(g.rolled_back_count, 1);
});

stub.close();
console.log(`\nprogram_atomic: ${passed} passed, ${failed} failed`);
if (failed > 0) process.exit(1);
