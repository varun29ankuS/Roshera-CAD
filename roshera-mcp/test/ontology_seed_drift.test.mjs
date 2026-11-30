// ontology seed drift -- does the ontology graph's seed say what the MCP says?
//
// roshera-backend/api-server/ontology/seed.jsonl is what the Omnigraph sidecar
// serves api-server's /api/ontology/* routes from. Its `mcp` meanings are a
// second statement of VERB_MEANINGS and DOMAIN_WORDS (src/metatools.ts), and
// its Tool nodes of the tool table. Two independently kept statements of one
// fact drift unless a gate compares them, so this one does, both directions:
//
//   (d1) every (word, domain) -> tool of VERB_MEANINGS is a Meaning with that
//        Resolves edge, and every mcp Resolves edge is in VERB_MEANINGS;
//   (d2) every (word, domain) -> concept of DOMAIN_WORDS is a Denotes edge of
//        an mcp Meaning, and every mcp Denotes edge is in DOMAIN_WORDS;
//   (d3) the Tool nodes are exactly the table's tools, with its benches;
//   (d4) every tool the seed names anywhere is registered;
//   (d5) the committed seed is what gen_seed.mjs generates now (so a change to
//        drawing_ontology.jsonl or the standards rules cannot go unseeded).
//
//   npm run test:gates:build && node test/ontology_seed_drift.test.mjs
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const ONTOLOGY = join(HERE, "..", "..", "roshera-backend", "api-server", "ontology");
const SEED = process.env.SEED_PATH ?? join(ONTOLOGY, "seed.jsonl");

const { buildTable } = await import(pathToFileURL(join(HERE, ".build", "surface.js")).href);
const { metaFor } = await import(pathToFileURL(join(HERE, ".build", "registry.js")).href);
const { VERB_MEANINGS, DOMAIN_WORDS } = await import(pathToFileURL(join(HERE, ".build", "metatools.js")).href);
const { generateSeed } = await import(pathToFileURL(join(ONTOLOGY, "gen_seed.mjs")).href);

const text = readFileSync(SEED, "utf8");
const lines = text.split("\n").filter((l) => l.trim()).map((l) => JSON.parse(l));
const nodes = (type) => lines.filter((l) => l.type === type).map((l) => l.data);
const edges = (kind) => lines.filter((l) => l.edge === kind);
const meanings = new Map(nodes("Meaning").map((m) => [m.key, m]));
const mcpKey = (key) => meanings.get(key)?.source === "mcp";

let passed = 0;
const check = (label, fn) => {
  fn();
  passed++;
  console.log(`  ok - ${label}`);
};

const setOf = (xs) => new Set(xs);
const sameSet = (a, b, what) => {
  const onlyA = [...a].filter((x) => !b.has(x)).sort();
  const onlyB = [...b].filter((x) => !a.has(x)).sort();
  assert.deepEqual({ only_mcp: onlyA, only_seed: onlyB }, { only_mcp: [], only_seed: [] }, what);
};

check("(d1) the seed's verb meanings are VERB_MEANINGS, both ways", () => {
  const want = new Set();
  for (const { words, means } of Object.values(VERB_MEANINGS))
    for (const w of words) for (const [domain, tool] of Object.entries(means)) want.add(`${domain}/${w} -> ${tool}`);
  const got = setOf(edges("Resolves").filter((e) => mcpKey(e.from)).map((e) => `${e.from} -> ${e.to}`));
  sameSet(want, got, "VERB_MEANINGS vs the seed's Resolves edges");
  assert.ok(want.size > 0, "VERB_MEANINGS is not empty (a vacuous pass is a fail)");
});

check("(d2) the seed's domain words are DOMAIN_WORDS, both ways", () => {
  const want = new Set();
  for (const [domain, map] of Object.entries(DOMAIN_WORDS))
    for (const [w, adds] of Object.entries(map)) for (const c of adds) want.add(`${domain}/${w} -> ${c}`);
  const got = setOf(edges("Denotes").filter((e) => mcpKey(e.from)).map((e) => `${e.from} -> ${e.to}`));
  sameSet(want, got, "DOMAIN_WORDS vs the seed's mcp Denotes edges");
  assert.ok(want.size > 0, "DOMAIN_WORDS is not empty");
});

const table = buildTable();
check("(d3) the seed's tools are the table's tools, with their benches", () => {
  const want = setOf(table.names().map((n) => `${n}@${metaFor(n).bench}`));
  const got = setOf(nodes("Tool").map((t) => `${t.name}@${t.bench}`));
  sameSet(want, got, "tool table vs the seed's Tool nodes");
});

check("(d4) every tool the seed names is registered", () => {
  const named = [
    ...edges("Resolves").map((e) => e.to),
    ...edges("ActsOn").map((e) => e.from),
    ...edges("FixedBy").map((e) => e.to),
  ];
  const missing = [...new Set(named)].filter((n) => !table.has(n));
  assert.deepEqual(missing, [], "tools the seed names that roshera-mcp does not register");
});

const regenerated = (await generateSeed()).text;
check("(d5) the committed seed is what gen_seed.mjs generates now", () => {
  assert.equal(
    text.replace(/\r\n/g, "\n"),
    regenerated,
    "seed.jsonl is stale: run `node roshera-backend/api-server/ontology/gen_seed.mjs`",
  );
});

console.log(`ontology_seed_drift: ${passed} checks passed`);
