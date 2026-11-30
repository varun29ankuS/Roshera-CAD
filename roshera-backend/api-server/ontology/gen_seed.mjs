// Generate the ontology seed (seed.jsonl, Omnigraph JSONL) from its sources.
//
//   cd roshera-mcp && npm run test:gates:build
//   node roshera-backend/api-server/ontology/gen_seed.mjs
//
// Sources, and nothing typed here beyond the trial's six concept -> tool links:
//   - roshera-mcp's tool table, benches and effects (the compiled
//     test/.build: surface.js, registry.js) -> Tool nodes;
//   - roshera-mcp's VERB_MEANINGS and DOMAIN_WORDS (metatools.js) -> Word,
//     Meaning (source: mcp), Concept, Resolves, Denotes;
//   - drawing_ontology.jsonl (this folder) -> the drawing concepts, their
//     relations, the layout check's issue kinds and their fixing tools, and
//     the drawing words (Meaning source: drawing);
//   - api-server/src/policy/policies/standards/*.cedar -> StandardRule nodes
//     (@id, @clause, @summary) and their CONSTRAINS edge (@concept).
//
// Refuses (exit 1) rather than writing a seed that names a tool the MCP does
// not register, a concept nobody declared, or a word two sources disagree on.
// roshera-mcp/test/ontology_seed_drift.test.mjs regenerates in memory and
// fails when the committed seed.jsonl differs.
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, "..", "..", "..");
const BUILD = join(REPO, "roshera-mcp", "test", ".build");
const STANDARDS = join(HERE, "..", "src", "policy", "policies", "standards");

// Concept -> the tools that act on it, for the MCP's own concepts (the
// 11-24 trial's REALISED_BY, now the ActsOn relation).
const MCP_ACTS_ON = {
  support: ["sim_setup"],
  force: ["sim_setup"],
  material: ["sim_materials"],
  constrain: ["psketch_constrain"],
  mate: ["assembly_mate"],
  revolute: ["assembly_mate"],
};

/** Every `@key("value")` annotation of one Cedar policy text. */
function annotations(text) {
  const out = {};
  for (const m of text.matchAll(/@([a-z_]+)\("((?:[^"\\]|\\.)*)"\)/g)) out[m[1]] = m[2];
  return out;
}

/** The standards rules: one entry per policy (`;`-terminated) in each file. */
function standardRules() {
  const rules = [];
  for (const f of readdirSync(STANDARDS).filter((n) => n.endsWith(".cedar")).sort()) {
    const src = readFileSync(join(STANDARDS, f), "utf8")
      .split("\n")
      .filter((l) => !l.trim().startsWith("//"))
      .join("\n");
    for (const policy of src.split(";").filter((p) => /\b(permit|forbid)\s*\(/.test(p))) {
      const a = annotations(policy);
      for (const k of ["id", "clause", "concept", "summary"])
        if (!a[k]) throw new Error(`${f}: a standards rule lacks @${k}`);
      rules.push({ id: a.id, clause: a.clause, concept: a.concept, summary: a.summary, file: f });
    }
  }
  return rules;
}

export async function generateSeed() {
  const { buildTableWithControls } = await import(pathToFileURL(join(BUILD, "surface.js")).href);
  const { metaFor } = await import(pathToFileURL(join(BUILD, "registry.js")).href);
  const { VERB_MEANINGS, DOMAIN_WORDS } = await import(pathToFileURL(join(BUILD, "metatools.js")).href);
  const { table } = buildTableWithControls();

  const nodes = []; // [type, data]
  const edges = []; // [edge, from, to]
  const tools = new Map();
  for (const t of table.all()) {
    const a = t.annotations ?? {};
    tools.set(t.name, {
      name: t.name,
      bench: metaFor(t.name).bench,
      effects: a.readOnlyHint ? "read" : a.destructiveHint ? "changes" : "additive",
    });
  }
  const needTool = (name, where) => {
    if (!tools.has(name)) throw new Error(`${where}: tool '${name}' is not registered by roshera-mcp`);
  };

  const words = new Set();
  const concepts = new Map(); // name -> summary | null
  const meanings = new Map(); // key -> {word, domain, source, resolves?, denotes:Set}
  const meaning = (word, domain, source) => {
    const key = `${domain}/${word}`;
    const m = meanings.get(key);
    if (m && m.source !== source)
      throw new Error(`'${word}' in ${domain} is defined by both ${m.source} and ${source}`);
    if (!m) meanings.set(key, { word, domain, source, denotes: new Set() });
    words.add(word);
    return meanings.get(key);
  };

  // The MCP's tables.
  for (const { words: ws, means } of Object.values(VERB_MEANINGS))
    for (const w of ws)
      for (const [domain, tool] of Object.entries(means)) {
        needTool(tool, `VERB_MEANINGS ${domain}/${w}`);
        meaning(w, domain, "mcp").resolves = tool;
      }
  for (const [domain, map] of Object.entries(DOMAIN_WORDS))
    for (const [w, adds] of Object.entries(map))
      for (const c of adds) {
        meaning(w, domain, "mcp").denotes.add(c);
        if (!concepts.has(c)) concepts.set(c, null);
      }
  const actsOn = [];
  for (const [c, ts] of Object.entries(MCP_ACTS_ON))
    for (const t of ts) {
      needTool(t, `MCP_ACTS_ON ${c}`);
      if (!concepts.has(c)) throw new Error(`MCP_ACTS_ON names '${c}', which no DOMAIN_WORDS entry does`);
      actsOn.push([t, c]);
    }

  // The drawing ontology.
  const relations = [];
  const issues = [];
  const lines = readFileSync(join(HERE, "drawing_ontology.jsonl"), "utf8").split("\n").filter((l) => l.trim());
  const rows = lines.map((l, i) => {
    try {
      return JSON.parse(l);
    } catch (e) {
      throw new Error(`drawing_ontology.jsonl:${i + 1}: ${e.message}`);
    }
  });
  for (const r of rows.filter((r) => r.concept && r.summary)) {
    if (concepts.has(r.concept)) throw new Error(`concept '${r.concept}' declared twice`);
    concepts.set(r.concept, r.summary);
  }
  const needConcept = (c, where) => {
    if (!concepts.has(c)) throw new Error(`${where}: concept '${c}' is not declared`);
  };
  for (const r of rows) {
    if (r.relation) {
      if (!["Has", "Measures", "Affects"].includes(r.relation)) throw new Error(`unknown relation ${r.relation}`);
      needConcept(r.from, `${r.relation}`);
      needConcept(r.to, `${r.relation}`);
      relations.push([r.relation, r.from, r.to]);
    } else if (r.acts_on) {
      needTool(r.acts_on, "acts_on");
      for (const c of r.concepts) {
        needConcept(c, `acts_on ${r.acts_on}`);
        actsOn.push([r.acts_on, c]);
      }
    } else if (r.issue) {
      for (const t of r.fixed_by) needTool(t, `issue ${r.issue}`);
      issues.push(r);
    } else if (r.word) {
      const m = meaning(r.word, r.domain, "drawing");
      for (const c of r.denotes) {
        needConcept(c, `word ${r.word}`);
        m.denotes.add(c);
      }
    } else if (!(r.concept && r.summary)) {
      throw new Error(`drawing_ontology.jsonl: a line of no known kind: ${JSON.stringify(r)}`);
    }
  }

  // The standards rules Cedar enforces.
  const rules = standardRules();
  for (const r of rules) needConcept(r.concept, `standards rule ${r.id}`);

  // Emit, sorted, so the seed is a pure function of its sources.
  const by = (f) => (a, b) => (f(a) < f(b) ? -1 : f(a) > f(b) ? 1 : 0);
  for (const t of [...tools.values()].sort(by((t) => t.name))) nodes.push(["Tool", t]);
  for (const w of [...words].sort()) nodes.push(["Word", { text: w }]);
  for (const [name, summary] of [...concepts].sort(by((e) => e[0])))
    nodes.push(["Concept", summary === null ? { name } : { name, summary }]);
  for (const [key, m] of [...meanings].sort(by((e) => e[0]))) {
    nodes.push(["Meaning", { key, word: m.word, domain: m.domain, source: m.source }]);
    edges.push(["Of", key, m.word]);
    if (m.resolves) edges.push(["Resolves", key, m.resolves]);
    for (const c of [...m.denotes].sort()) edges.push(["Denotes", key, c]);
  }
  for (const i of issues.sort(by((i) => i.issue))) {
    nodes.push(["IssueKind", { kind: i.issue, summary: i.summary }]);
    for (const t of [...i.fixed_by].sort()) edges.push(["FixedBy", i.issue, t]);
  }
  for (const r of rules.sort(by((r) => r.id))) {
    nodes.push(["StandardRule", { id: r.id, clause: r.clause, summary: r.summary }]);
    edges.push(["Constrains", r.id, r.concept]);
  }
  for (const [t, c] of actsOn.sort(by((e) => `${e[0]}|${e[1]}`))) edges.push(["ActsOn", t, c]);
  for (const [rel, from, to] of relations.sort(by((e) => `${e[0]}|${e[1]}|${e[2]}`))) edges.push([rel, from, to]);

  const out = [
    ...nodes.map(([type, data]) => JSON.stringify({ type, data })),
    ...edges.map(([edge, from, to]) => JSON.stringify({ edge, from, to, data: {} })),
  ];
  return {
    text: out.join("\n") + "\n",
    counts: {
      tools: tools.size,
      words: words.size,
      concepts: concepts.size,
      meanings: meanings.size,
      issue_kinds: issues.length,
      standard_rules: rules.length,
      lines: out.length,
    },
  };
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  try {
    const { text, counts } = await generateSeed();
    writeFileSync(join(HERE, "seed.jsonl"), text);
    console.log(`seed.jsonl: ${JSON.stringify(counts)}`);
  } catch (e) {
    console.error(`gen_seed: ${e.message}`);
    process.exit(1);
  }
}
