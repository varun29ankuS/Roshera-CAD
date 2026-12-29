/**
 * The sheet read compactly and the sheet as a document (drawing tools slice
 * 1), and the honest delta every sheet-changing drawing tool surfaces.
 *
 *   (s1) every new tool reaches its route (method + url), its arguments sent
 *        as the route reads them; absent optional arguments are not sent;
 *   (s2) the perception tools answer compactly: the summary as served, the
 *        issues filtered by view / severity with id, place, elements and fix,
 *        the score with its definitions, the certificate compact (first 20
 *        omissions, the station graph's lines and missing groups), and an
 *        unreadable certificate said so, never guessed;
 *   (s3) drawing_add_view finds like_view by name through the layout summary
 *        and sends its id and the projection as the route reads it;
 *   (s4) drawing_delete refuses without confirm and sends nothing;
 *   (s5) EVERY drawing-bench tool that changes a sheet surfaces the route's
 *        delta and its warning -- the warning first in the text. A new
 *        sheet-changing tool must join the table below or be exempted with
 *        its reason, or this check fails;
 *   (s6) disconnection gate: production table, drawing bench, full surface,
 *        read-only annotations, invoke reaches a route;
 *   (s7) find_tool finds each new tool for the words an agent would use.
 *
 *     npm run test:gates:build && node test/drawing_sheet.test.mjs
 */
import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const D = "cccccccc-1111-4222-8333-555555555555";
const GONE = "dddddddd-1111-4222-8333-555555555555";
const FRONT_ID = "aaaaaaaa-1111-4222-8333-555555555555";

const WARNING =
  "THE SHEET IS NO LONGER COMPLETE: 1 dimension(s) it stated are now left off (80); fix them or tell the engineer before going on";
const DELTA = {
  certificate: {
    sound: [true, true],
    complete: [true, false],
    counts: { consistent: [12, 11], not_dimensioned: [0, 1], stale: [0, 0] },
  },
  completeness_lost: true,
  soundness_lost: false,
  newly_unplaced: [{ id: "3f2a9c", label: "80", kind: "length", view: "TOP", reason: "on no view of the sheet" }],
  issues_added: [
    {
      id: "i-0badc0de",
      kind: "text_clear",
      severity: "error",
      space: "view:FRONT/band:top",
      message: "'12' overlaps '8' by 0.40 mm",
      fix: ["drawing_move_dimension"],
    },
  ],
  issues_added_count: 1,
  issues_removed: ["i-1234abcd"],
  score: { grade: [0.5, 0.425], fill: [0.3, 0.3], unplaced: [0, 1], cover: [0.4, 0.4] },
};
const withDelta = (o) => ({ ...o, delta: DELTA, warning: WARNING });

const SUMMARY = {
  drawing_id: D,
  sheet: { size: "A3", orientation: "landscape", width_mm: 420, height_mm: 297, projection: "third" },
  scales: ["1:1"],
  fill: 0.3011,
  views: [
    { name: "FRONT", id: FRONT_ID, kind: "front", scale: "1:1", space: "view:FRONT", centre: [140.3, 197.1], bands: [] },
    { name: "TOP", id: "bbbbbbbb-1111-4222-8333-555555555555", kind: "top", scale: "1:1", space: "view:TOP", centre: [140.3, 90], bands: [] },
  ],
  free: [{ id: "free:1", box: [250, 20, 400, 120], size: [150, 100] }],
  dimensions: { placed: 9, unplaced: 0, unplaced_first: [] },
};
const ISSUES = {
  drawing_id: D,
  count: 3,
  errors: 1,
  warnings: 2,
  issues: [
    { id: "i-00000001", kind: "text_clear", source: "spaces", severity: "error", space: "view:FRONT/band:top", view: "FRONT", box: [1, 2, 3, 4], elements: ["d20"], texts: ["8"], message: "'12' overlaps '8'", fix: ["drawing_move_dimension"] },
    { id: "i-00000002", kind: "lane_pitch", source: "spaces", severity: "warning", space: "view:TOP/band:left", view: "TOP", box: [5, 6, 7, 8], elements: ["d21"], message: "first lane 4 mm", fix: ["drawing_move_dimension"] },
    { id: "i-00000003", kind: "table_anchor", source: "spaces", severity: "warning", space: "table:hole", box: [9, 9, 9, 9], elements: ["table:hole"], message: "the table floats", fix: [] },
  ],
};
const SCORE = {
  drawing_id: D,
  score: { fill: 0.3, cover: 0.4, grade: 0.425, bar: 0.8, below_bar: 3 },
  definitions: { fill: "the views' geometry area over the printable area", grade: "the lowest score of any space" },
};
const CERT = {
  owner: { kind: "legacy", document_id: "doc" },
  sound: true,
  complete: false,
  counts: { consistent: 12, stale: 0, not_dimensioned: 25, waived: 0 },
  omission_summary: ["25 lengths not dimensioned on TOP"],
  omissions: Array.from({ length: 25 }, (_, k) => ({ key: `k${k}`, view: "TOP", kind: "length", label: `${k}`, reason: "not_on_sheet", waiver: null })),
  facts: [{ label: "SHOULD NOT BE SENT" }],
  quality: { passed: true, issues: [] },
  station_completeness: {
    per_axis: [
      { axis: "X", stations: 6, located: 6, missing: [] },
      { axis: "Z", stations: 4, located: 2, missing: [{ offsets: [12.0, 12.0], faces: [7, 9] }] },
    ],
    not_covered: [3],
    synthetic_origin: true,
    summary: ["X · 6 of 6 located ✓", "Z · 2 of 4 located ✗ · z = 12 (faces 7, 9) located by nothing"],
  },
  solid_soundness: [{ reading: "stale", solid_id: 1 }],
};

let seen = [];
const stub = http.createServer((req, res) => {
  let raw = "";
  req.on("data", (c) => (raw += c));
  req.on("end", () => {
    const url = req.url ?? "";
    const body = raw ? JSON.parse(raw) : null;
    seen.push({ method: req.method, url, agent: req.headers["x-roshera-agent"] ?? null, body });
    const json = (status, obj) => {
      res.writeHead(status, { "Content-Type": "application/json" });
      res.end(JSON.stringify(obj));
    };
    const P = `/api/drawings/${D}`;
    const m = req.method;
    if (m === "GET" && url === `${P}/layout-summary`) return json(200, SUMMARY);
    if (m === "GET" && url === `${P}/issues`) return json(200, ISSUES);
    if (m === "GET" && url === `${P}/score`) return json(200, SCORE);
    if (m === "GET" && url === `${P}/certificate`) return json(200, CERT);
    if (m === "GET" && url === `/api/drawings/${GONE}/certificate`)
      return json(200, { owner: { kind: "part", part_id: "p" }, unavailable_reason: "cannot re-measure: the part is gone", solid_soundness: [] });
    if (m === "GET" && url === `${P}/quality`) return json(200, { passed: true, sheet_utilization: 0.3, issues: [] });
    if (m === "POST" && url === `${P}/views/chosen`)
      return json(200, withDelta({ done: "drawn", views: [{ view_id: "v", name: "SECTION B-B", scale: 1, position_mm: [9, 9] }] }));
    if (m === "POST" && url === `${P}/views`)
      return json(200, withDelta({ view_id: "eeeeeeee-1111-4222-8333-555555555555", aligned: true, feedback: { certificate_before: { sound: true, complete: true }, certificate_after: { sound: true, complete: false } } }));
    if (url === `${P}/scheme`) {
      const locations = {
        by_scheme: true,
        exactly_once: false,
        still_free: [{ axis: "Y", says: "face 9: nothing on the sheet places it" }],
        said_twice: [],
      };
      return json(200, m === "GET" ? { scheme: null, locations } : withDelta({ locations }));
    }
    if (m === "GET" && url === "/api/drawings")
      return json(200, [{ id: D, owner: { kind: "legacy", document_id: "doc" }, name: "BRACKET", sheet: "A3 landscape", views: 4 }]);
    if (m === "GET" && url === P)
      return json(200, {
        id: D,
        name: "BRACKET",
        owner: { kind: "legacy", document_id: "doc" },
        sheet_size: "A3",
        orientation: "landscape",
        projection: "third",
        title_block: { material: "S275" },
        views: [{ id: FRONT_ID, name: "FRONT", projection: { kind: "front" }, scale: 1, position_mm: [10, 20], dimensions: [{}, {}], show_hidden: true, polylines: [{ points: [[0, 0], [1, 1]] }] }],
        hole_sites: [{}, {}],
        fcf_blocks: [],
        datum_symbols: [{}],
        details: [],
        dimension_edits: { a: {} },
      });
    if (m === "DELETE" && url === P) return json(200, { success: true, id: D });
    if (m === "PATCH" && url === `${P}/rename`) return json(200, withDelta({ success: true, id: D, name: body?.name }));
    if (m === "PATCH" && url === `${P}/title-block`) return json(200, withDelta({ material: body?.material ?? "", drawn_by: "" }));
    if (m === "POST" && url === `${P}/layout`)
      return json(200, withDelta({ success: true, verb: body?.verb, grade_before: 0.5, grade_after: 0.425, below_bar_before: 2, below_bar_after: 3, spaces_changed: [], issues_created: [], issues_resolved: [], certificate: { sound: true, complete: false } }));
    if (m === "PATCH" && url === `${P}/projection`) return json(200, withDelta({ success: true, projection: body?.projection }));
    if (m === "PATCH" && url === `${P}/sheet`) return json(200, withDelta({ success: true, sheet: { sheet_size: body?.sheet_size } }));
    if (url.startsWith(`${P}/dimensions/`) && (m === "POST" || m === "PATCH"))
      return json(200, withDelta({ success: true, dimension: { id: "d20" }, certificate: { sound: true, complete: false } }));
    // The dimensioning tools (slice 2).
    if (
      (m === "POST" && (url === `${P}/added-dimensions` || url === `${P}/restyle` || url === `${P}/count` || url === `${P}/notes` || url === `${P}/edits`)) ||
      (url.startsWith(`${P}/added-dimensions/`) && (m === "PATCH" || m === "DELETE"))
    )
      return json(200, withDelta({ success: true, done: "stub", dimensions: [{ id: "a1b2c3", kind: "length", value: 20 }] }));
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

const NEW_TOOLS = [
  ["drawing_layout_summary", { drawing_id: D }, "GET", `/api/drawings/${D}/layout-summary`],
  ["drawing_issues", { drawing_id: D }, "GET", `/api/drawings/${D}/issues`],
  ["drawing_score", { drawing_id: D }, "GET", `/api/drawings/${D}/score`],
  ["drawing_certificate", { drawing_id: D }, "GET", `/api/drawings/${D}/certificate`],
  ["drawing_add_view", { drawing_id: D, name: "LEFT", projection: "left", like_view: FRONT_ID }, "POST", `/api/drawings/${D}/views`],
  ["drawing_scheme", { drawing_id: D, action: "read" }, "GET", `/api/drawings/${D}/scheme`],
  ["drawing_list", {}, "GET", "/api/drawings"],
  ["drawing_get", { drawing_id: D }, "GET", `/api/drawings/${D}`],
  ["drawing_delete", { drawing_id: D, confirm: true }, "DELETE", `/api/drawings/${D}`],
  ["drawing_rename", { drawing_id: D, name: "BRACKET 2" }, "PATCH", `/api/drawings/${D}/rename`],
];

await check("(s1) every new tool reaches its route", async () => {
  for (const [name, args, method, url] of NEW_TOOLS) {
    seen = [];
    const r = await call(name, args);
    assert.notEqual(r.isError, true, `${name}: ${r.content?.[0]?.text}`);
    assert.ok(
      seen.some((s) => s.method === method && s.url === url),
      `${name} must call ${method} ${url}; saw ${JSON.stringify(seen.map((s) => [s.method, s.url]))}`,
    );
  }
  seen = [];
  await call("drawing_rename", { drawing_id: D, name: "BRACKET 2" });
  assert.deepEqual(seen[0].body, { name: "BRACKET 2" });
});

await check("(s2) the perception tools answer compactly and honestly", async () => {
  const summary = textOf(await call("drawing_layout_summary", { drawing_id: D }));
  assert.deepEqual(summary, SUMMARY, "the summary is served as the kernel wrote it");

  const issues = textOf(await call("drawing_issues", { drawing_id: D }));
  assert.equal(issues.count, 3);
  assert.deepEqual(issues.issues[0], {
    id: "i-00000001",
    kind: "text_clear",
    severity: "error",
    where: "view:FRONT/band:top",
    box: [1, 2, 3, 4],
    elements: ["d20"],
    texts: ["8"],
    message: "'12' overlaps '8'",
    fix: ["drawing_move_dimension"],
  });
  assert.deepEqual(issues.issues[2].fix, [], "no tool fixes a floating table yet: said, not invented");
  const top = textOf(await call("drawing_issues", { drawing_id: D, view: "top" }));
  assert.deepEqual(top.issues.map((i) => i.id), ["i-00000002"], "narrowed to TOP");
  assert.equal(top.of, 3);
  const errors = textOf(await call("drawing_issues", { drawing_id: D, severity: "error" }));
  assert.deepEqual(errors.issues.map((i) => i.id), ["i-00000001"]);

  const score = textOf(await call("drawing_score", { drawing_id: D }));
  assert.deepEqual(score.definitions, SCORE.definitions, "every number comes with its definition");

  const cert = textOf(await call("drawing_certificate", { drawing_id: D }));
  assert.equal(cert.sound, true);
  assert.equal(cert.complete, false);
  assert.deepEqual(cert.counts, { consistent: 12, not_dimensioned: 25 }, "the counts that are not zero");
  assert.equal(cert.omissions.length, 20);
  assert.equal(cert.omissions_more, 5);
  assert.equal(cert.omissions[0].id, "k0");
  assert.deepEqual(cert.stations.summary, CERT.station_completeness.summary);
  assert.deepEqual(cert.stations.missing, [
    { axis: "Z", located: "2 of 4", groups: [{ offsets_mm: [12, 12], faces: [7, 9] }], more: 0 },
  ]);
  assert.ok(!JSON.stringify(cert).includes("SHOULD NOT BE SENT"), "the facts stay out of the text");

  const gone = textOf(await call("drawing_certificate", { drawing_id: GONE }));
  assert.equal(gone.certificate, null);
  assert.match(gone.unavailable_reason, /cannot re-measure/, "an unreadable certificate is said so");
});

await check("(s3) drawing_add_view finds like_view by name and sends what the route reads", async () => {
  const r = await call("drawing_add_view", { drawing_id: D, name: "LEFT", projection: "left", like_view: "front" });
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  assert.deepEqual(
    seen.map((s) => [s.method, s.url]),
    [
      ["GET", `/api/drawings/${D}/layout-summary`],
      ["POST", `/api/drawings/${D}/views`],
    ],
  );
  assert.deepEqual(seen[1].body, { name: "LEFT", like_view: FRONT_ID, projection: { kind: "left" } });
  seen = [];
  await call("drawing_add_view", { drawing_id: D, name: "LEFT", projection: "left", like_view: FRONT_ID, position_mm: [50, 60], scale: 0.5 });
  assert.deepEqual(seen.map((s) => s.method), ["POST"], "an id needs no lookup");
  assert.deepEqual(seen[0].body, { name: "LEFT", like_view: FRONT_ID, projection: { kind: "left" }, position_mm: [50, 60], scale: 0.5 });
  seen = [];
  const refused = await call("drawing_add_view", { drawing_id: D, name: "LEFT", projection: "left", like_view: "SIDE" });
  assert.equal(refused.isError, true);
  assert.match(refused.content[0].text, /no view 'SIDE'.*FRONT, TOP/);
  assert.ok(!seen.some((s) => s.method === "POST"), "nothing is added on a view that is not there");
});

await check("(s3) drawing_add_view asks for a section, a detail or a slanted view by face", async () => {
  const cases = [
    [{ section: { through: [7], along: "horizontal" } }, { shows: "section", on: "TOP", cuts: [{ through: [7], along: "horizontal" }], flip: false }],
    [
      { section: { through: [7], along: "horizontal", then: [{ through: [8] }, { through: [3], offset_mm: 5 }] } },
      {
        shows: "section",
        on: "TOP",
        cuts: [
          { through: [7], along: "horizontal" },
          { through: [8], along: "horizontal" },
          { through: [3], offset_mm: 5 },
        ],
        flip: false,
      },
    ],
    [{ section: { through: [7], half: true } }, { shows: "section", on: "TOP", cuts: [{ through: [7] }], flip: false, half: true }],
    [{ detail: { around: [4, 5] } }, { shows: "detail", on: "TOP", around: [4, 5] }],
    [{ square_to: { face: 9 } }, { shows: "square_to", face: 9, on: "TOP" }],
  ];
  for (const [ask, view] of cases) {
    seen = [];
    const r = await call("drawing_add_view", { drawing_id: D, like_view: "TOP", ...ask });
    assert.notEqual(r.isError, true, r.content?.[0]?.text);
    assert.deepEqual(seen.map((s) => [s.method, s.url]), [["POST", `/api/drawings/${D}/views/chosen`]]);
    assert.deepEqual(seen[0].body, { view });
  }
  for (const unclear of [
    {},
    { name: "LEFT" },
    { name: "LEFT", projection: "left", detail: { around: [4] } },
    { detail: { around: [4] }, square_to: { face: 9 } },
    { name: "LEFT", projection: "left", redraws: "SECTION A-A" },
  ]) {
    seen = [];
    const r = await call("drawing_add_view", { drawing_id: D, like_view: FRONT_ID, ...unclear });
    assert.equal(r.isError, true, JSON.stringify(unclear));
    assert.equal(seen.length, 0, "nothing is sent");
  }
});

await check("(s3) drawing_scheme sends places and groups as the route reads them", async () => {
  const route = `/api/drawings/${D}/scheme`;
  const r = await call("drawing_scheme", {
    drawing_id: D,
    action: "set",
    x: [3, 4],
    y: [7],
    groups: [
      { name: "holes", features: [8, 9], along: "x", how: "symmetric", about: [3, 4] },
      { name: "row", features: [10, 11, 12], along: "y", how: "equal_chain" },
      { name: "bolts", features: [13, 14], how: "polar", centre: 7 },
    ],
  });
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  assert.deepEqual(seen.map((s) => [s.method, s.url]), [["PATCH", route]]);
  assert.deepEqual(seen[0].body, {
    scheme: {
      datums: [{ between: [3, 4] }, { face: 7 }, "part_end"],
      groups: [
        {
          name: "holes",
          features: [8, 9],
          direction: "x",
          measured: { how: "symmetric_about", place: { between: [3, 4] } },
        },
        { name: "row", features: [10, 11, 12], direction: "y", measured: { how: "equal_chain" } },
        {
          name: "bolts",
          features: [13, 14],
          measured: {
            how: "polar",
            centre: { axis: 7 },
            angle_from: { direction: "x" },
            equally_spaced: true,
          },
        },
      ],
    },
  });
  const said = textOf(await call("drawing_scheme", { drawing_id: D, action: "read" }));
  assert.deepEqual(said.locations.still_free, {
    count: 1,
    first: ["Y: face 9: nothing on the sheet places it"],
  });
  seen = [];
  await call("drawing_scheme", { drawing_id: D, action: "clear" });
  assert.deepEqual(seen.map((s) => [s.method, s.url]), [["DELETE", route]]);
  for (const [unclear, says] of [
    [{ action: "read", x: [3] }, /go with action "set"/],
    [
      { action: "set", groups: [{ name: "holes", features: [8], how: "symmetric" }] },
      /"holes" is symmetric: give its about/,
    ],
  ]) {
    seen = [];
    const refused = await call("drawing_scheme", { drawing_id: D, ...unclear });
    assert.equal(refused.isError, true, JSON.stringify(unclear));
    assert.match(refused.content[0].text, says);
    assert.equal(seen.length, 0, "nothing is sent");
  }
});

await check("(s4) drawing_delete refuses without confirm and sends nothing", async () => {
  const refused = await call("drawing_delete", { drawing_id: D });
  assert.equal(refused.isError, true);
  assert.equal(refused.structuredContent?.error_code, "confirmation_required");
  assert.ok(!seen.some((s) => s.method === "DELETE"), "no DELETE without confirm");
  const done = textOf(await call("drawing_delete", { drawing_id: D, confirm: true }));
  assert.equal(done.deleted, true);
});

// Every drawing-bench tool that changes a sheet, with a call that reaches
// its route. A tool that changes no sheet is exempted by name, with why.
const CHANGES = {
  drawing_set_dimension: { drawing_id: D, dimension_id: "d20", value: 8 },
  drawing_dimension_properties: { drawing_id: D, dimension_id: "d20", prefix: "2X" },
  drawing_set_projection: { drawing_id: D, projection: "first" },
  drawing_set_sheet: { drawing_id: D, sheet_size: "A2" },
  drawing_set_title: { drawing_id: D, title: "BRACKET", material: "S275" },
  drawing_move_dimension: { drawing_id: D, dimension: "d20", lane: 2 },
  drawing_align: { drawing_id: D, dimensions: ["d20", "d21"] },
  drawing_move_view: { drawing_id: D, view: "TOP", to: [140, 90] },
  drawing_reattach_leader: { drawing_id: D, dimension: "d27" },
  drawing_remove_view: { drawing_id: D, view: "RIGHT" },
  drawing_remove_dimension: { drawing_id: D, dimension: "d19", reason: "stated twice" },
  drawing_add_view: { drawing_id: D, name: "LEFT", projection: "left", like_view: FRONT_ID },
  drawing_scheme: { drawing_id: D, action: "set", x: [3] },
  drawing_rename: { drawing_id: D, name: "BRACKET 2" },
  // The dimensioning tools (slice 2).
  drawing_add_dimension: { drawing_id: D, view: "TOP", kind: "diameter", face: 7 },
  drawing_add_dimension_group: {
    drawing_id: D,
    view: "FRONT",
    datum: { type: "plane", face: 1 },
    features: [{ type: "plane", face: 2 }],
    along: "z",
    style: "chain",
  },
  drawing_reattach_dimension: { drawing_id: D, dimension_id: "a1b2c3", face: 8 },
  drawing_delete_added_dimension: { drawing_id: D, dimension_id: "a1b2c3" },
  drawing_restore_dimension: { drawing_id: D, dimension_id: "d19" },
  drawing_restyle_dimensions: { drawing_id: D, style: "ordinate", view: "FRONT", along: "x" },
  drawing_count_dimensions: { drawing_id: D, dimension_ids: ["d3", "d4"], mode: "count" },
  drawing_notes: { drawing_id: D, notes: ["NO PAINT."] },
  drawing_edits: { drawing_id: D, edits: [{ tool: "drawing_notes", args: { notes: ["NO PAINT."] } }], preview: false },
};
const NOT_A_SHEET_EDIT = {
  make_drawing: "makes a new sheet: there is no sheet before it to compare",
  drawing_export_sheet: "writes a file; the sheet is unchanged",
  drawing_delete: "the sheet is gone: there is no after",
  dimension_part: "an image and table of a part, no sheet",
  gdt_datum: "authors GD&T on the PART (its sidecar), not a sheet route",
  gdt_fcf: "authors GD&T on the PART",
  gdt_fcf_update: "edits GD&T on the PART",
  gdt_fcf_delete: "edits GD&T on the PART",
  gdt_datum_update: "edits GD&T on the PART",
  gdt_datum_delete: "edits GD&T on the PART",
  gdt_dimensional_delete: "edits GD&T on the PART",
  gdt_thread: "states which of the PART's holes are tapped",
  guidance_decide: "records a stated decision as the reading of the PART (audit log), no sheet route",
};

await check("(s5) every sheet-changing drawing tool surfaces the delta and its warning, first", async () => {
  const drawingTools = table
    .names()
    .filter((n) => metaFor(n).bench === "drawing" && !table.get(n).annotations?.readOnlyHint);
  const unlisted = drawingTools.filter((n) => !(n in CHANGES) && !(n in NOT_A_SHEET_EDIT));
  assert.deepEqual(unlisted, [], "a sheet-changing drawing tool with no delta case and no exemption");
  for (const [name, args] of Object.entries(CHANGES)) {
    resetSessionGates();
    const r = await call(name, args);
    assert.notEqual(r.isError, true, `${name}: ${r.content?.[0]?.text}`);
    const text = r.content[r.content.length - 1].text;
    const out = JSON.parse(text);
    assert.equal(Object.keys(out)[0], "warning", `${name}: the warning leads the answer`);
    assert.equal(out.warning, WARNING, `${name}: the route's warning, verbatim`);
    assert.equal(out.delta?.certificate?.complete, "true -> false", `${name}: ${text}`);
    assert.deepEqual(out.delta?.certificate?.counts_changed, { consistent: "12 -> 11", not_dimensioned: "0 -> 1" }, name);
    assert.match(out.delta?.newly_unplaced?.[0] ?? "", /^3f2a9c '80' \(length on TOP\)/, name);
    assert.match(out.delta?.issues_added?.[0] ?? "", /^i-0badc0de ERROR text_clear in view:FRONT\/band:top: .*\[fix: drawing_move_dimension\]$/, name);
    assert.deepEqual(out.delta?.issues_removed, ["i-1234abcd"], name);
    assert.deepEqual(out.delta?.score, { grade: "0.5 -> 0.425", fill: "0.3 -> 0.3", unplaced: "0 -> 1" }, `${name}: changed numbers, grade and fill`);
  }
});

await check("(s6) production table, drawing bench, full surface, read-only, invoke reaches a route", async () => {
  const full = new Set(exposedNamesFor(table, "full"));
  for (const [name] of NEW_TOOLS) {
    assert.ok(table.has(name), name);
    assert.equal(metaFor(name).bench, "drawing", name);
    assert.ok(full.has(name), `${name} in the full surface`);
  }
  for (const name of ["drawing_layout_summary", "drawing_issues", "drawing_score", "drawing_certificate", "drawing_list", "drawing_get"]) {
    assert.equal(table.get(name).annotations?.readOnlyHint, true, `${name} reads`);
  }
  for (const name of ["drawing_delete", "drawing_rename"]) {
    assert.equal(table.get(name).annotations?.destructiveHint, true, `${name} changes or removes`);
  }
  seen = [];
  const r = await table.get("invoke").handler({ name: "drawing_layout_summary", args: { drawing_id: D } }, {});
  assert.notEqual(r.isError, true, r.content?.[0]?.text);
  assert.deepEqual(seen.map((s) => [s.method, s.url]), [["GET", `/api/drawings/${D}/layout-summary`]]);
});

await check("(s7) find_tool finds each new tool for an agent's words", async () => {
  const find = table.get("find_tool");
  const ranked = async (query) => {
    const r = await find.handler({ query }, {});
    const t = JSON.parse(r.content[0].text);
    return (t.results ?? t.matches ?? []).map((m) => m.name);
  };
  const cases = [
    ["a compact summary of the sheet layout: view boxes, free regions, fill", "drawing_layout_summary"],
    ["list the layout issues on the drawing sheet", "drawing_issues"],
    ["the composition score numbers of the drawing sheet", "drawing_score"],
    ["is the drawing sheet sound and complete: read its certificate", "drawing_certificate"],
    ["add a left view to the drawing sheet", "drawing_add_view"],
    ["which features on the drawing sheet are still free, not located", "drawing_scheme"],
    ["set the origin of the drawing's hole table", "drawing_scheme"],
    ["list every drawing sheet", "drawing_list"],
    ["delete this drawing sheet", "drawing_delete"],
    ["rename the drawing sheet", "drawing_rename"],
  ];
  const misses = [];
  for (const [query, want] of cases) {
    const names = await ranked(query);
    if (!names.slice(0, 3).includes(want)) misses.push(`${query} -> [${names.slice(0, 3).join(", ")}]`);
  }
  assert.deepEqual(misses, [], misses.join("\n"));
});

stub.close();
console.log(`drawing_sheet: ${passed}/9 passed`);
