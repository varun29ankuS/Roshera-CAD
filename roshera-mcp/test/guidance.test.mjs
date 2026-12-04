/**
 * Agent guidance, phase 1 (plan Task 7): the rule changes and the next calls
 * every sheet edit answers with, as the agent reads them; the three guidance
 * tools; the look's direction; one reasoning session per process.
 *
 *   npm run test:gates:build && node test/guidance.test.mjs
 */
import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const D = "cccccccc-2222-4222-8333-555555555555";

const VERDICT = {
  id: "draft.primary_datum_is_the_seat:0123456789abcdef",
  rule: "draft.primary_datum_is_the_seat",
  grade: "nudge",
  text: "The primary datum A is on face 31 (120 mm²), but face 4 is the largest flat (6000 mm²).",
  why: "A part is measured the way it is held.",
  sources: [
    {
      provenance: { kind: "standard", body: "bis", designation: "IS 10721", edition: "1983", clause: "3.5" },
      equivalent: "ISO 5459:1981",
      edition_check_pending: true,
    },
  ],
  draft_rule: true,
  resolve_with: [{ tool: "gdt_datum", args: { part_id: 7, label: "A", face_id: 4 } }],
};
const NEXT = [
  { tool: "gdt_datum", args: { part_id: 7, label: "A", face_id: 4 }, why: VERDICT.text, from: VERDICT.id },
  { tool: "render_part", args: { part_id: 7, az: -135, el: -35, mode: "ids" }, why: "unseen", from: "read.look_every_side:aa" },
];
const EDIT = {
  material: "S275",
  warning: null,
  next: NEXT,
  delta: {
    certificate: { sound: [true, true], complete: [true, true], counts: {} },
    newly_unplaced: [],
    issues_added: [],
    issues_added_count: 0,
    issues_removed: [],
    score: { grade: [0.5, 0.5], fill: [0.3, 0.3] },
    rules: {
      version: "3f9a0c1d2e3f4a5b",
      opened: [VERDICT, { ...VERDICT, id: "x:1", grade: "inform", draft_rule: false }],
      opened_count: 2,
      closed: ["read.look_every_side:aa"],
      regraded: [{ id: "y:2", from: "inform", to: "nudge" }],
      recorded: true,
      part_read: true,
    },
  },
};

let seen = [];
let unavailable = false;
const stub = http.createServer((req, res) => {
  let raw = "";
  req.on("data", (c) => (raw += c));
  req.on("end", () => {
    const url = req.url ?? "";
    seen.push({ method: req.method, url, body: raw ? JSON.parse(raw) : null, headers: req.headers });
    const json = (status, obj) => {
      res.writeHead(status, { "Content-Type": "application/json" });
      res.end(JSON.stringify(obj));
    };
    if (url.startsWith(`/api/drawings/${D}/title-block`) || url.startsWith(`/api/drawings/${D}/rename`)) {
      if (unavailable) {
        return json(200, { ...EDIT, delta: { ...EDIT.delta, rules: { unavailable: true, reason: "rulebook: pack drafting does not parse" } } });
      }
      return json(200, EDIT);
    }
    if (url.startsWith("/api/agent/parts/7/render")) {
      return json(200, { png_base64: "", width: 64, height: 64, view: "x", mode: "ids", face_legend: [], open_edges: 0, nonmanifold_edges: 0, guidance: { recorded: true, newly_seen: 3, still_unseen: 2 } });
    }
    if (url.startsWith("/api/guidance/status")) return json(200, { part_id: 7, open: { nudge: 2 }, next: NEXT });
    if (url.startsWith("/api/guidance/review")) return json(200, { rulebook_version: "3f9a0c1d2e3f4a5b", verdicts: [VERDICT], next: NEXT, sheet: null });
    if (url === "/api/guidance/decisions") {
      return json(200, { recorded: true, verdicts_delta: { opened: [], closed: [VERDICT.id], regraded: [] }, next: NEXT });
    }
    return json(404, { error: "not stubbed", url });
  });
});
stub.listen(0, "127.0.0.1");
await once(stub, "listening");
process.env.ROSHERA_URL = `http://127.0.0.1:${stub.address().port}`;

const { buildTable } = await import(pathToFileURL(join(HERE, ".build", "surface.js")).href);
const { deltaReport } = await import(pathToFileURL(join(HERE, ".build", "drawing_delta.js")).href);
const { resetSessionGates } = await import(pathToFileURL(join(HERE, ".build", "gates.js")).href);

const table = buildTable();
const call = (name, args = {}) => {
  const entry = table.get(name);
  assert.ok(entry, `${name} is registered in the production table`);
  return entry.handler(args, {});
};
const textOf = (r) => JSON.parse(r.content[r.content.length - 1].text);

let passed = 0;
const check = async (label, fn) => {
  seen = [];
  unavailable = false;
  resetSessionGates();
  await fn();
  passed += 1;
  console.log(`  ok - ${label}`);
};

await check("renders opened rules with grade, id, draft mark and source", async () => {
  const { delta } = deltaReport(EDIT);
  const rules = delta.rules;
  assert.ok(Array.isArray(rules), JSON.stringify(delta));
  assert.match(rules[0], /^rules: \+2 opened, -1 closed, 1 regraded {2}\(rulebook 3f9a/);
  assert.match(rules[0], /draft rules marked \*/);
  const line = rules.find((l) => l.includes("draft.primary_datum_is_the_seat*"));
  assert.ok(line, rules.join("\n"));
  assert.match(line, /▲ nudge {2}draft\.primary_datum_is_the_seat\* {2}The primary datum A/);
  assert.match(line, /why: A part is measured/);
  assert.match(line, /\[IS 10721:1983 §3\.5 ≡ ISO 5459:1981\]/);
  assert.ok(
    rules.some((l) => l.startsWith("  · inform  draft.primary_datum_is_the_seat  ")),
    `an approved rule carries no mark: ${rules.join("\n")}`,
  );
  const keys = Object.keys(delta);
  assert.ok(keys.indexOf("rules") > keys.indexOf("issues_added"), `rules after the issues: ${keys}`);
});

await check("renders next as numbered calls", async () => {
  const { delta } = deltaReport(EDIT);
  assert.deepEqual(delta.next, [
    'next:',
    '  1. gdt_datum {"part_id":7,"label":"A","face_id":4} — draft.primary_datum_is_the_seat:0123456789abcdef',
    '  2. render_part {"part_id":7,"az":-135,"el":-35,"mode":"ids"} — read.look_every_side:aa',
  ]);
  const keys = Object.keys(delta);
  assert.equal(keys[keys.length - 1], "next", "next comes last");
});

await check("renders unavailable rules with the reason", async () => {
  const { delta } = deltaReport({ ...EDIT, delta: { ...EDIT.delta, rules: { unavailable: true, reason: "rulebook: pack x does not parse" } } });
  assert.deepEqual(delta.rules, ["rules: unavailable — rulebook: pack x does not parse"]);
});

await check("guidance_decide requires a reason", async () => {
  const r = await call("guidance_decide", { part_id: 7, topic: "datum", value: { label: "A", face_id: 4 }, reason: "   " });
  assert.equal(r.isError, true, JSON.stringify(r));
  assert.equal(seen.length, 0, "nothing is sent without a reason");
  const ok = await call("guidance_decide", { part_id: 7, topic: "datum", value: { label: "A", face_id: 4 }, reason: "seats on the table" });
  assert.notEqual(ok.isError, true, JSON.stringify(ok));
  const hit = seen.find((s) => s.method === "POST" && s.url === "/api/guidance/decisions");
  assert.deepEqual(hit.body, { part_id: 7, topic: "datum", value: { label: "A", face_id: 4 }, reason: "seats on the table" });
  const out = textOf(ok);
  assert.equal(out.recorded, true);
  assert.equal(out.next[0], "next:");
});

await check("render_part sends az and el", async () => {
  await call("render_part", { part_id: 7, mode: "ids", view: "iso", size: 256, az: -135, el: -35 });
  const hit = seen.find((s) => s.url.startsWith("/api/agent/parts/7/render"));
  assert.ok(hit, JSON.stringify(seen.map((s) => s.url)));
  const q = new URL(hit.url, "http://x").searchParams;
  assert.equal(q.get("az"), "-135");
  assert.equal(q.get("el"), "-35");
  seen = [];
  await call("render_part", { part_id: 7, mode: "ids", view: "top", size: 256 });
  const plain = new URL(seen[0].url, "http://x").searchParams;
  assert.equal(plain.get("az"), null, "no angles when none were given");
});

// Review fix 10: an angle not given is not sent (never `el=undefined`); the
// route then names the missing partner.
await check("render_part sends only the angles given", async () => {
  seen = [];
  await call("render_part", { part_id: 7, mode: "ids", view: "iso", size: 256, az: 30 });
  const hit = seen.find((s) => s.url.startsWith("/api/agent/parts/7/render"));
  assert.ok(hit, JSON.stringify(seen.map((s) => s.url)));
  assert.ok(!hit.url.includes("undefined"), hit.url);
  const q = new URL(hit.url, "http://x").searchParams;
  assert.equal(q.get("az"), "30");
  assert.equal(q.has("el"), false, hit.url);
});

// Review fix 11: a decision states its value; the tool's schema requires it,
// as the route refuses a decision without one.
await check("guidance_decide requires a value", async () => {
  const schema = table.get("guidance_decide").schema;
  const args = { part_id: 7, topic: "function", reason: "it carries the motor" };
  assert.equal(schema.safeParse(args).success, false, "no value: refused");
  assert.equal(schema.safeParse({ ...args, value: null }).success, false, "a null value: refused");
  assert.equal(schema.safeParse({ ...args, value: "a motor plate" }).success, true);
  assert.equal(schema.safeParse({ ...args, value: { label: "A", face_id: 4 } }).success, true);
});

await check("every request carries one session id per process", async () => {
  await call("guidance_status", { part_id: 7 });
  await call("render_part", { part_id: 7, mode: "ids", view: "iso", size: 256 });
  const ids = seen.map((s) => s.headers["x-roshera-session"]);
  assert.equal(ids.length, 2);
  assert.ok(ids[0] && ids[0].length >= 16, JSON.stringify(ids));
  assert.equal(ids[0], ids[1], "one id for the process");
});

await check("each guidance tool reaches its route", async () => {
  const cases = [
    ["guidance_status", { part_id: 7 }, "GET", "/api/guidance/status?part_id=7"],
    ["guidance_status", { drawing_id: D }, "GET", `/api/guidance/status?drawing_id=${D}`],
    ["guidance_review", { drawing_id: D }, "GET", `/api/guidance/review?drawing_id=${D}`],
    ["guidance_decide", { part_id: 7, topic: "process", value: "cnc_3_axis", reason: "milled from plate" }, "POST", "/api/guidance/decisions"],
  ];
  for (const [name, args, method, url] of cases) {
    seen = [];
    const r = await call(name, args);
    assert.notEqual(r.isError, true, `${name}: ${JSON.stringify(r)}`);
    assert.ok(seen.some((s) => s.method === method && s.url === url), `${name} must call ${method} ${url}; saw ${JSON.stringify(seen.map((s) => [s.method, s.url]))}`);
  }
  const review = textOf(await call("guidance_review", { part_id: 7 }));
  assert.ok(review.rules.some((l) => l.includes("draft.primary_datum_is_the_seat*")), JSON.stringify(review.rules));
  const both = await call("guidance_status", { part_id: 7, drawing_id: D });
  assert.equal(both.isError, true, "part_id and drawing_id together are refused");
});

console.log(`guidance: ${passed} passed`);
stub.close();
