/**
 * extrude_face and psketch_edit: a face moved without a cutting body, and what a
 * sketch already has, changed or removed. A person could do both in the app and
 * an agent could do neither.
 *
 * Driven through the real dispatch stack against a stub of the server:
 *
 *   (e1) extrude_face sends the part's uuid, the face and the signed distance, and
 *        the part keeps its uuid;
 *   (e2) a distance of 0 is refused before anything is sent;
 *   (e3) each psketch_edit action goes to its own route;
 *   (e4) an action without what it needs is refused, naming it, with nothing sent;
 *   (e5) an edit the sketch cannot take comes back as the server's refusal;
 *   (e6) the server has every route these two send to.
 *
 *     npm run test:gates:build && node test/part_edits.test.mjs
 */
import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const PART = "5a5a5a5a-0000-4000-8000-0000000000f1";
const SKETCH = "5a5a5a5a-0000-4000-8000-0000000000aa";
const RULE = "5a5a5a5a-0000-4000-8000-0000000000bb";
const LINE = "5a5a5a5a-0000-4000-8000-0000000000cc";

let seen = [];
let conflict = false;

const stub = http.createServer((req, res) => {
  const url = req.url ?? "";
  let raw = "";
  req.on("data", (c) => (raw += c));
  req.on("end", () => {
    const body = raw.length ? JSON.parse(raw) : undefined;
    seen.push({ method: req.method, url, body });
    const send = (status, payload) => {
      res.writeHead(status, { "Content-Type": "application/json" });
      res.end(payload === undefined ? undefined : JSON.stringify(payload));
    };
    const at = `${req.method} ${url}`;
    if (at === "POST /api/timeline/checkpoint") return send(200, { id: "cp-1", name: body?.name });
    if (at === "POST /api/blackboard/entries") return send(200, { id: "bb-1", text: body?.text, author: "agent" });
    if (at === "GET /api/document/units") return send(200, { unit: "mm" });
    if (at === "GET /api/scene/snapshot") {
      return send(200, { objects: [{ id: PART, analytical_geometry: { solid_id: 7 } }] });
    }
    if (at === "POST /api/geometry/face/extrude") {
      return send(200, { success: true, solid_id: 7, object: { id: PART }, stats: { triangle_count: 12 } });
    }
    if (at === `GET /api/csketch/${SKETCH}/constraints`) return send(200, [{ id: RULE }]);
    if (at === `PATCH /api/csketch/${SKETCH}/constraint/${RULE}/value`) {
      return conflict
        ? send(409, { success: false, error: "the sketch cannot take 5", error_code: "sketch_conflict" })
        : send(200, { constraint: { id: RULE } });
    }
    if (at === `DELETE /api/csketch/${SKETCH}/constraint/${RULE}`) return send(204);
    if (at === `POST /api/csketch/${SKETCH}/delete`) return send(200, { lines: [] });
    send(404, {});
  });
});
stub.listen(0, "127.0.0.1");
await once(stub, "listening");
process.env.ROSHERA_URL = `http://127.0.0.1:${stub.address().port}`;
process.env.ROSHERA_MCP_PERCEPTION_TIMEOUT_MS = "500";

const { buildTable } = await import(pathToFileURL(join(HERE, ".build", "surface.js")).href);
const table = buildTable();
const call = (name, args) => table.get(name).handler(args, {});
const textOf = (result) => result.content.map((c) => c.text ?? "").join("\n");
const mine = () => seen.filter((s) => /face\/extrude|csketch/.test(s.url));

let passed = 0;
const check = async (label, fn) => {
  seen = [];
  await fn();
  passed += 1;
  console.log(`  ok - ${label}`);
};

const cp = await call("timeline_checkpoint", { name: "thicken the base plate by 3 mm", branch: "main" });
assert.notEqual(cp.isError, true, JSON.stringify(cp));

await check("(e1) a face is pushed by its part, its id and a signed distance", async () => {
  const r = await call("extrude_face", { part_id: 7, face_id: 3, distance: -2.5 });
  assert.notEqual(r.isError, true, textOf(r));
  assert.deepEqual(mine().map((s) => s.body), [{ object_uuid: PART, face_id: 3, distance: -2.5 }]);
  const out = JSON.parse(r.content[0].text);
  assert.deepEqual([out.object_uuid, out.part_id, out.moved_face, out.distance], [PART, 7, 3, -2.5]);
});

await check("(e2) a distance of 0 is refused before anything is sent", async () => {
  const takes = (distance) =>
    table.get("extrude_face").schema.safeParse({ part_id: 7, face_id: 3, distance }).success;
  assert.deepEqual([takes(0), takes(-1), takes(1)], [false, true, true]);
});

await check("(e3) each sketch edit goes to its own route", async () => {
  const edits = [
    [{ action: "list" }, "GET", "constraints", undefined],
    [{ action: "set_value", constraint_id: RULE, value: 42 }, "PATCH", `constraint/${RULE}/value`, { value: 42 }],
    [{ action: "remove_constraint", constraint_id: RULE }, "DELETE", `constraint/${RULE}`, undefined],
    [{ action: "delete", entities: [{ Line: LINE }] }, "POST", "delete", { entities: [{ Line: LINE }] }],
  ];
  for (const [args, method, path, body] of edits) {
    seen = [];
    const r = await call("psketch_edit", { csketch_id: SKETCH, ...args });
    assert.notEqual(r.isError, true, `${args.action}: ${textOf(r)}`);
    assert.deepEqual(mine(), [{ method, url: `/api/csketch/${SKETCH}/${path}`, body }]);
  }
});

await check("(e4) an edit without what it needs says so and sends nothing", async () => {
  const lacking = [
    [{ action: "set_value", value: 4 }, "constraint_id"],
    [{ action: "set_value", constraint_id: RULE }, "value"],
    [{ action: "remove_constraint" }, "constraint_id"],
    [{ action: "delete", entities: [] }, "entities"],
  ];
  for (const [args, field] of lacking) {
    seen = [];
    const r = await call("psketch_edit", { csketch_id: SKETCH, ...args });
    assert.equal(r.isError, true, args.action);
    assert.match(textOf(r), new RegExp(`needs ${field}\\b`));
    assert.deepEqual(mine(), []);
  }
});

await check("(e5) a value the sketch cannot take comes back refused", async () => {
  conflict = true;
  const r = await call("psketch_edit", { csketch_id: SKETCH, action: "set_value", constraint_id: RULE, value: 5 });
  conflict = false;
  assert.equal(r.isError, true);
  assert.match(textOf(r), /cannot take 5/);
});

await check("(e6) the server has every one of these routes", async () => {
  const main = readFileSync(join(HERE, "..", "..", "roshera-backend", "api-server", "src", "main.rs"), "utf8");
  const routes = [
    ["/api/geometry/face/extrude", "post(extrude_face_endpoint)"],
    ["/api/csketch/{id}/constraints", "get(csketch::list_constraints)"],
    ["/api/csketch/{id}/constraint/{cid}/value", "patch(csketch::update_constraint_value)"],
    ["/api/csketch/{id}/constraint/{cid}", "delete(csketch::delete_constraint)"],
    ["/api/csketch/{id}/delete", "post(csketch::delete_entities)"],
  ];
  for (const [path, handler] of routes) {
    const at = main.indexOf(`"${path}"`);
    assert.ok(at > 0, `${path} is not a route`);
    assert.ok(main.slice(at, at + 160).includes(handler), `${path} is not answered by ${handler}`);
  }
});

console.log(`\n${passed} checks passed`);
stub.close();
process.exit(0);
