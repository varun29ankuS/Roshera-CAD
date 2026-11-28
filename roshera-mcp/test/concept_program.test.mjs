// The concept recipe -> kernel program translation has ONE home (2026-11-28,
// Varun: "this is deterministic software"): src/concept_program.ts. The
// `concepts` playbook's worked example is generated from it, and roshera-app's
// "Build this one" imports the same source file and runs the same program --
// so the agent's path and the button's path cannot drift apart.
//
// Groups:
//   (d) DETERMINISM -- the same recipe gives a byte-identical program, twice.
//   (w) WORKED EXAMPLE -- the playbook's cad_program ops ARE the translation's
//       output for concept A, byte for byte.
//   (r) REFUSAL -- a blended recipe is refused with the fillet procedure.
//   (s) SHARED -- the translation and the cad_program chaining rule live in
//       files with no imports at all, the only shape both packages can load
//       (Node16 here needs '.js' specifiers, the app's strip-types loader
//       '.ts'); kb_concepts.ts and cad_program.ts use them, not copies.
//
// Run: npm run test:gates:build && node test/concept_program.test.mjs  (exit 0 = pass)

import { readFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const src = join(here, "..", "src");

let failures = 0;
const fail = (m) => {
  failures += 1;
  console.error(`  FAIL ${m}`);
};
const pass = (m) => console.log(`  ok - ${m}`);
const check = (cond, m) => (cond ? pass(m) : fail(m));

const shared = await import("./.build/concept_program.js");
const kb = await import("./.build/tools/kb_concepts.js");
const chaining = await import("./.build/program_chaining.js");

// (d)
const [A, B, C] = kb.BRACKET_CONCEPT_SET.concepts;
for (const c of [A, B]) {
  const one = JSON.stringify(shared.recipeToProgram(c.recipe));
  const two = JSON.stringify(shared.recipeToProgram(c.recipe));
  check(one === two, `(d) concept ${c.id}: the same recipe gives a byte-identical program twice`);
  check(!one.includes('"refused"'), `(d) concept ${c.id} builds statically`);
}

// (w)
const example = kb.conceptsExample();
const program = example.steps.find((s) => s.tool === "cad_program");
check(program !== undefined, "(w) the worked example runs one cad_program");
const fromTranslation = shared.recipeToProgram(A.recipe);
check(
  program !== undefined && JSON.stringify(program.args.ops) === JSON.stringify(fromTranslation.ops),
  "(w) the worked example's ops are recipeToProgram(concept A), byte for byte",
);
check(kb.recipeToProgram === shared.recipeToProgram, "(w) kb_concepts re-exports the shared function, not a copy");

// (r)
const refused = shared.recipeToProgram(C.recipe);
check(refused.refused === true, "(r) concept C (a blend) is refused");
check(
  typeof refused.reason === "string" && /fillet_edges/.test(refused.reason) && /concave/.test(refused.reason),
  "(r) the refusal names the fillet procedure",
);
const control = shared.recipeToProgram({ steps: [{ op: "union", shape: { kind: "box", center: [0, 0, 0], width: 1, depth: 1, height: 1 } }] });
check(Array.isArray(control.ops) && control.ops.length === 1, "(r) control: the same recipe without a blend builds");

// (s)
const importLine = /^\s*import\s/m;
const programSrc = readFileSync(join(src, "concept_program.ts"), "utf8");
const chainSrc = readFileSync(join(src, "program_chaining.ts"), "utf8");
check(!importLine.test(programSrc), "(s) concept_program.ts imports nothing");
check(!importLine.test(chainSrc), "(s) program_chaining.ts imports nothing");
check(importLine.test("import { x } from './y.js'"), "(s) control: the import detector sees an import");
const kbSrc = readFileSync(join(src, "tools", "kb_concepts.ts"), "utf8");
check(/from "\.\.\/concept_program\.js"/.test(kbSrc), "(s) kb_concepts.ts imports the translation");
check(!/function\s+(recipeToProgram|shapeOps)\b/.test(kbSrc), "(s) kb_concepts.ts holds no second translation");
const cadSrc = readFileSync(join(src, "cad_program.ts"), "utf8");
check(/from "\.\/program_chaining\.js"/.test(cadSrc), "(s) cad_program.ts imports the chaining rule");
check(!/function\s+substitutePlaceholders\b/.test(cadSrc), "(s) cad_program.ts holds no second chaining rule");
check(typeof chaining.substitutePlaceholders === "function", "(s) the chaining rule is exported");
check(
  JSON.stringify(chaining.substitutePlaceholders({ a: "$0.part_id", b: "$$5" }, 1, [{ part_id: 7 }])) === '{"a":7,"b":"$5"}',
  "(s) the chaining rule resolves '$N.key' and unescapes '$$'",
);

if (failures > 0) {
  console.error(`concept_program: ${failures} check(s) failed`);
  process.exit(1);
}
console.log("concept_program: all checks passed");
