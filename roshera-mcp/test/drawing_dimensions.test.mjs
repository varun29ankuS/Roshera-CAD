/**
 * The agent's dimensioning tools (drawing tools slice 2): it names WHAT and
 * WHERE, the kernel measures.
 *
 *   (d1) every tool reaches its route (method + url) and sends exactly what
 *        the route reads -- the view and the dimension / group / callout, the
 *        features by id, never a value; absent optional arguments are not
 *        sent;
 *   (d2) the answer leads with the warning, then what was done, the
 *        dimensions as measured, the policy's decision and the delta;
 *   (d3) a refusal by the drawing policy surfaces the policy id and the hint
 *        naming the tool to use instead; a kernel refusal its typed reason;
 *   (d4) drawing_dimension_properties sends the new flags (decimals, inspection,
 *        arrows / text flipped, not_to_scale) as the annotate route reads them;
 *   (d5) disconnection gate: production table, drawing bench, full surface,
 *        annotations (the list reads, the adds add, the rest change), invoke
 *        reaches a route;
 *   (d6) find_tool finds each tool for the words an agent would use.
 *
 *     npm run test:gates:build && node test/drawing_dimensions.test.mjs
 */
import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const D = "cccccccc-2222-4222-8333-555555555555";
const DENIED = "dddddddd-2222-4222-8333-555555555555";

const WARNING = null;
const DELTA = {
  certificate: { sound: [true, true], complete: [false, true], counts: { consistent: [12, 13], not_dimensioned: [1, 0] } },
  completeness_lost: false,
  soundness_lost: false,
  newly_unplaced: [],
  issues_added: [],
  issues_added_count: 0,
  issues_removed: [],
  score: { grade: [0.5, 0.5], fill: [0.3, 0.3] },
};
const ANSWER = {
  success: true,
  verb: "add_dimension",
  done: "added 20 on FRONT (a3f2c1), measured by the kernel",
  dimensions: [{ id: "a3f2c1", view: "FRONT", kind: "length", value: 20.0000001, unit: "mm", label: "20", ink: "20", faces: [3, 5], added: true }],
  feedback: { certificate_before: { sound: true, complete: false }, certificate_after: { sound: true, complete: true }, note: "the certificate improved" },
  certificate: { sound: true, complete: true, station_completeness: ["Z · 3 of 3 located ✓"] },
  policy: { decision: "allow", policies: ["authority.agent_may_arrange"], action: "add_dimension" },
  delta: DELTA,
  warning: WARNING,
};
const POLICY_DENIED = {
  error_code: "policy_denied",
  error: "add_dimension by an agent on Sheet::x is refused by policy std.iso129_1.dimension_once (ISO 129-1 §5.1); nothing was changed",
  hint: "The sheet states this dimension already (ISO 129-1: each once). Move the one it has (drawing_move_dimension) or restyle it (drawing_restyle_dimensions)",
  details: { gate: "drawing_policy", decision: { decision: "deny", policies: ["std.iso129_1.dimension_once"] } },
};

let seen = [];
const stub = http.createServer((req, res) => {
  let raw = "";
  req.on("data", (c) => (raw += c));
  req.on("end", () => {
    const url = req.url ?? "";
    const body = raw ? JSON.parse(raw) : null;
    seen.push({ method: req.method, url, body });
    const json = (status, obj) => {
      res.writeHead(status, { "Content-Type": "application/json" });
      res.end(JSON.stringify(obj));
    };
    const P = `/api/drawings/${D}`;
    const m = req.method;
    if (m === "POST" && url === `/api/drawings/${DENIED}/added-dimensions`) return json(403, POLICY_DENIED);
    if (m === "POST" && url === `${P}/added-dimensions` && body?.dimension?.kind === "callout" && body.dimension.callout === "thread")
      return json(400, {
        error_code: "invalid_parameter",
        error: "the kernel recognises no thread on a part",
        details: { gate: "dimension_tool", reason: "no_thread_data" },
      });
    if (m === "POST" && url === `${P}/edits`)
      return json(200, body.preview ? { ...ANSWER, preview: true, would: "x", png_base64: "AAAA" } : ANSWER);
    if (m === "POST" && url === `${P}/notes`) return json(200, { ...ANSWER, notes: body.notes.map((text) => ({ text, by: "Claude" })) });
    if (m === "POST" && (url === `${P}/added-dimensions` || url === `${P}/restyle` || url === `${P}/count`)) return json(200, ANSWER);
    if (url.startsWith(`${P}/added-dimensions/`) && (m === "PATCH" || m === "DELETE")) return json(200, ANSWER);
    if (m === "POST" && url.startsWith(`${P}/dimensions/`) && url.endsWith("/restore")) return json(200, ANSWER);
    if (m === "PATCH" && url.startsWith(`${P}/dimensions/`)) return json(200, { ...ANSWER, dimension: { id: "d3", ink: "40.4" } });
    if (m === "GET" && url === `${P}/suppressed-dimensions`)
      return json(200, { drawing_id: D, count: 1, suppressed: [{ id: "d19", key: "k19", view: "TOP", kind: "length", label: "30", by: "Claude", reason: "stated twice" }] });
    json(404, { error_code: "not_found", error: `no stub for ${m} ${url}` });
  });
});
stub.listen(0, "127.0.0.1");
await once(stub, "listening");
process.env.ROSHERA_URL = `http://127.0.0.1:${stub.address().port}`;

const { buildTable, exposedNamesFor } = await import(pathToFileURL(join(HERE, ".build", "surface.js")).href);
const { metaFor } = await import(pathToFileURL(join(HERE, ".build", "registry.js")).href);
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
  resetSessionGates();
  await fn();
  passed += 1;
  console.log(`  ok - ${label}`);
};

const plane = (face) => ({ type: "plane", face });
const TOOLS = [
  [
    "drawing_add_dimension",
    { drawing_id: D, view: "FRONT", kind: "linear", from: plane(3), to: plane(5), along: "z" },
    "POST",
    `/api/drawings/${D}/added-dimensions`,
    { view: "FRONT", dimension: { kind: "linear", from: plane(3), to: plane(5), along: "z" } },
  ],
  [
    "drawing_add_dimension_group",
    { drawing_id: D, view: "FRONT", datum: plane(3), features: [plane(5), plane(7)], along: "z", style: "chain" },
    "POST",
    `/api/drawings/${D}/added-dimensions`,
    { view: "FRONT", group: { datum: plane(3), features: [plane(5), plane(7)], along: "z", style: "chain" } },
  ],
  [
    "drawing_add_dimension",
    { drawing_id: D, view: "TOP", kind: "callout", callout: "hole", face: 9 },
    "POST",
    `/api/drawings/${D}/added-dimensions`,
    { view: "TOP", dimension: { kind: "callout", face: 9, callout: "hole" } },
  ],
  [
    "drawing_add_dimension",
    { drawing_id: D, view: "TOP", kind: "angle", from: plane(3), to: plane(5), opening: "obtuse" },
    "POST",
    `/api/drawings/${D}/added-dimensions`,
    { view: "TOP", dimension: { kind: "angle", from: plane(3), to: plane(5), opening: "obtuse" } },
  ],
  [
    "drawing_reattach_dimension",
    { drawing_id: D, dimension_id: "a3f2c1", to: plane(7) },
    "PATCH",
    `/api/drawings/${D}/added-dimensions/a3f2c1`,
    { to: plane(7) },
  ],
  ["drawing_delete_added_dimension", { drawing_id: D, dimension_id: "a3f2c1" }, "DELETE", `/api/drawings/${D}/added-dimensions/a3f2c1`, null],
  ["drawing_restore_dimension", { drawing_id: D, dimension_id: "d19" }, "POST", `/api/drawings/${D}/dimensions/d19/restore`, null],
  ["drawing_suppressed_dimensions", { drawing_id: D }, "GET", `/api/drawings/${D}/suppressed-dimensions`, null],
  [
    "drawing_restyle_dimensions",
    { drawing_id: D, style: "ordinate", dimensions: ["d3", "d4"] },
    "POST",
    `/api/drawings/${D}/restyle`,
    { style: "ordinate", dimensions: ["d3", "d4"] },
  ],
  [
    "drawing_count_dimensions",
    { drawing_id: D, dimension_ids: ["d3", "d4"], mode: "count" },
    "POST",
    `/api/drawings/${D}/count`,
    { dimensions: ["d3", "d4"], mode: "count" },
  ],
  [
    "drawing_notes",
    { drawing_id: D, notes: ["BREAK SHARP EDGES 0.2 MAX."] },
    "POST",
    `/api/drawings/${D}/notes`,
    { notes: ["BREAK SHARP EDGES 0.2 MAX."] },
  ],
];

await check("(d1) every tool reaches its route and sends what it reads, never a value", async () => {
  for (const [name, args, method, url, body] of TOOLS) {
    seen = [];
    const r = await call(name, args);
    assert.notEqual(r.isError, true, `${name}: ${r.content?.[0]?.text}`);
    const hit = seen.find((s) => s.method === method && s.url === url);
    assert.ok(hit, `${name} must call ${method} ${url}; saw ${JSON.stringify(seen.map((s) => [s.method, s.url]))}`);
    assert.deepEqual(hit.body, body, `${name} sends exactly what the route reads`);
    assert.ok(!JSON.stringify(hit.body ?? {}).includes('"value"'), `${name} never sends a value`);
  }
});

await check("(d2) the answer leads with the warning, then what was done, measured", async () => {
  const out = textOf(await call("drawing_add_dimension", { drawing_id: D, view: "FRONT", kind: "diameter", face: 4 }));
  assert.equal(Object.keys(out)[0], "warning");
  assert.equal(out.done, ANSWER.done);
  assert.deepEqual(out.dimensions[0], {
    id: "a3f2c1",
    view: "FRONT",
    kind: "length",
    value: 20,
    unit: "mm",
    ink: "20",
    faces: [3, 5],
    added: true,
  });
  assert.equal(out.policy.decision, "allow");
  assert.equal(out.delta.certificate.complete, "false -> true");
  assert.deepEqual(seen[0].body, { view: "FRONT", dimension: { kind: "diameter", face: 4 } }, "no absent key is sent");
});

await check("(d3) a policy refusal names the rule and the tool to use instead; a kernel refusal its reason", async () => {
  const r = await call("drawing_add_dimension", { drawing_id: DENIED, view: "RIGHT", kind: "linear", from: plane(3), to: plane(5), along: "z" });
  assert.equal(r.isError, true);
  const text = r.content.map((c) => c.text).join("\n");
  assert.match(text, /std\.iso129_1\.dimension_once/, "the policy id");
  assert.match(text, /drawing_move_dimension/, "the tool to use instead");
  const t = await call("drawing_add_dimension", { drawing_id: D, view: "TOP", kind: "callout", callout: "thread", face: 9 });
  assert.equal(t.isError, true);
  assert.match(t.content.map((c) => c.text).join("\n"), /no thread/);
});

await check("(d4) drawing_dimension_properties sends the new flags", async () => {
  const r = await call("drawing_dimension_properties", {
    drawing_id: D,
    dimension_id: "d3",
    decimals: 1,
    inspection: true,
    arrows_flipped: true,
    text_flipped: false,
  });
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  const patch = seen.find((s) => s.method === "PATCH");
  assert.deepEqual(patch.body, { decimals: 1, inspection: true, arrows_flipped: true, text_flipped: false });
  seen = [];
  await call("drawing_dimension_properties", { drawing_id: D, dimension_id: "d3", decimals: null });
  assert.deepEqual(seen.find((s) => s.method === "PATCH").body, { decimals: null }, "null puts the precision back");
});

await check("(d5) production table, drawing bench, full surface, annotations, invoke", async () => {
  const full = new Set(exposedNamesFor(table, "full"));
  for (const [name] of TOOLS) {
    assert.ok(table.has(name), name);
    assert.equal(metaFor(name).bench, "drawing", name);
    assert.ok(full.has(name), `${name} in the full surface`);
  }
  assert.equal(table.get("drawing_suppressed_dimensions").annotations?.readOnlyHint, true, "the list reads");
  for (const name of ["drawing_add_dimension", "drawing_add_dimension_group"]) {
    assert.equal(table.get(name).annotations?.destructiveHint, false, `${name} only adds`);
  }
  for (const name of [
    "drawing_reattach_dimension",
    "drawing_delete_added_dimension",
    "drawing_restore_dimension",
    "drawing_restyle_dimensions",
    "drawing_count_dimensions",
    "drawing_notes",
  ]) {
    assert.equal(table.get(name).annotations?.destructiveHint, true, `${name} changes what exists`);
  }
  seen = [];
  const r = await table.get("invoke").handler({ name: "drawing_suppressed_dimensions", args: { drawing_id: D } }, {});
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  assert.deepEqual(seen.map((s) => [s.method, s.url]), [["GET", `/api/drawings/${D}/suppressed-dimensions`]]);
});

await check("(d7) the notes come back in their order with their writer", async () => {
  const r = await call("drawing_notes", { drawing_id: D, notes: ["NO PAINT.", "DEBURR ALL HOLES."] });
  const t = JSON.parse(r.content[r.content.length - 1].text);
  assert.deepEqual(t.notes, [
    { text: "NO PAINT.", by: "Claude" },
    { text: "DEBURR ALL HOLES.", by: "Claude" },
  ]);
});

await check("(d8) a batch carries each tool's own call, sends one, and a bad edit sends none", async () => {
  const edits = [
    { tool: "drawing_move_view", args: { view: "TOP", to: [140, 90] } },
    { tool: "drawing_add_view", args: { like_view: "TOP", section: { through: [7] } } },
    { tool: "drawing_delete_added_dimension", args: { dimension_id: "a3f2c1" } },
  ];
  seen = [];
  const shown = await call("drawing_edits", { drawing_id: D, edits, preview: true });
  assert.notEqual(shown.isError, true, shown.content?.[0]?.text);
  assert.equal(shown.content[0].type, "image");
  const sent = seen.filter((s) => s.method !== "GET");
  assert.deepEqual(sent.map((s) => [s.method, s.url]), [["POST", `/api/drawings/${D}/edits`]]);
  assert.equal(sent[0].body.preview, true);
  assert.deepEqual(
    sent[0].body.edits.map((e) => [e.method, e.path]),
    [["POST", "layout"], ["POST", "views/chosen"], ["DELETE", "added-dimensions/a3f2c1"]],
  );
  assert.equal(sent[0].body.edits[0].body.verb, "move_view");
  assert.deepEqual(sent[0].body.edits[1].body.view.cuts[0].through, [7]);

  seen = [];
  const bad = await call("drawing_edits", {
    drawing_id: D,
    edits: [edits[0], { tool: "drawing_add_view", args: { like_view: "TOP" } }],
    preview: false,
  });
  assert.equal(bad.isError, true);
  assert.match(JSON.stringify(bad), /edit 2/);
  assert.deepEqual(seen.filter((s) => s.method !== "GET"), [], "nothing sent");
});

await check("(d6) find_tool finds each tool for an agent's words", async () => {
  const find = table.get("find_tool");
  const ranked = async (query) => {
    const r = await find.handler({ query }, {});
    const t = JSON.parse(r.content[0].text);
    return (t.results ?? t.matches ?? []).map((m) => m.name);
  };
  const cases = [
    ["add a dimension between two faces of the part on the drawing, measured by the kernel", "drawing_add_dimension"],
    ["add a baseline group of locations from a datum face", "drawing_add_dimension_group"],
    ["add a hole callout to the drawing", "drawing_add_dimension"],
    ["reattach the dimension I added to another face", "drawing_reattach_dimension"],
    ["delete a dimension I added to the sheet", "drawing_delete_added_dimension"],
    ["restore a suppressed dimension", "drawing_restore_dimension"],
    ["list the suppressed dimensions of the sheet", "drawing_suppressed_dimensions"],
    ["restyle the locations as a chain or ordinate", "drawing_restyle_dimensions"],
    ["count equal radii on one callout", "drawing_count_dimensions"],
    ["write a note about edge breaks and finish on the sheet", "drawing_notes"],
    ["preview several sheet edits together before making them", "drawing_edits"],
  ];
  const misses = [];
  for (const [query, want] of cases) {
    const names = await ranked(query);
    if (!names.slice(0, 3).includes(want)) misses.push(`${query} -> [${names.slice(0, 3).join(", ")}]`);
  }
  assert.deepEqual(misses, [], misses.join("\n"));
});

stub.close();
console.log(`drawing_dimensions: ${passed}/8 passed`);
