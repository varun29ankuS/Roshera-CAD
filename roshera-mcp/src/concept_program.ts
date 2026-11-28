/**
 * CONCEPT RECIPE -> KERNEL PROGRAM: the ONE translation (2026-11-28).
 *
 * A concept card's recipe (roshera-app/src/lib/concept-recipe.ts) becomes the
 * `cad_program` op list that builds it, one kernel verb per shape. Two callers,
 * one function, so they cannot drift:
 *  - the `concepts` playbook generates its worked example from it
 *    (tools/kb_concepts.ts), so the agent is taught exactly this mapping;
 *  - roshera-app's "Build this one" imports THIS SOURCE FILE and runs the
 *    program it returns against the kernel's REST routes
 *    (roshera-app/src/lib/concept-run.ts) -- deterministic code, never a chat
 *    message a language model re-reads and rebuilds by hand.
 *
 * NO IMPORTS, on purpose: this package resolves '.js' specifiers (Node16) and
 * the app's loaders '.ts' ones, so a file both load can import neither way.
 * Erasable TypeScript only (no enums, no namespaces) for the same reason.
 * test/concept_program.test.mjs pins both rules.
 */

type V3 = [number, number, number];

export interface ConceptShape {
  kind: "box" | "plate" | "cylinder" | "cone" | "rib" | "slot";
  [field: string]: unknown;
}
export interface ConceptStep {
  op: "union" | "subtract" | "intersect";
  shape: ConceptShape;
  blend?: number;
}
export interface ConceptRecipe {
  steps: ConceptStep[];
}

export interface ProgramOp {
  tool: string;
  args: Record<string, unknown>;
}

export type ConceptProgram = { ops: ProgramOp[] } | { refused: true; reason: string };

const r9 = (v: number) => Math.round(v * 1e9) / 1e9;
const sub = (a: V3, b: V3): V3 => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const add = (a: V3, b: V3): V3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
const scale = (a: V3, k: number): V3 => [a[0] * k, a[1] * k, a[2] * k];
const dot = (a: V3, b: V3) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const cross = (a: V3, b: V3): V3 => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const norm = (a: V3) => Math.sqrt(dot(a, a));
const unit = (a: V3): V3 => scale(a, 1 / norm(a));
const tidy = (a: V3): V3 => [r9(a[0]), r9(a[1]), r9(a[2])];
const isDefault = (a: unknown, d: V3) => a === undefined || (Array.isArray(a) && a.every((x, i) => x === d[i]));

/** The ops that make one shape, and the index (within them) of the op whose
 *  result is the shape's solid. */
function shapeOps(s: ConceptShape, at: number): { ops: ProgramOp[]; solid: number } {
  const v = (k: string) => s[k] as V3;
  const n = (k: string) => s[k] as number;
  switch (s.kind) {
    case "box":
    case "plate": {
      const u = (s.u_axis as V3 | undefined) ?? [1, 0, 0];
      const w = (s.v_axis as V3 | undefined) ?? [0, 1, 0];
      const frame = isDefault(s.u_axis, [1, 0, 0]) && isDefault(s.v_axis, [0, 1, 0]) ? {} : { plane: { origin: [0, 0, 0], u_axis: u, v_axis: w } };
      const box: ProgramOp = { tool: "create_box", args: { ...frame, center: v("center"), width: n("width"), depth: n("depth"), height: n("height") } };
      if (s.kind === "box") return { ops: [box], solid: 0 };
      // Plate: round the four edges parallel to the height direction, each the
      // edge furthest toward its corner (the mounting_plate playbook's recipe).
      const normal = tidy(unit(cross(u, w)));
      const corners: Array<[number, number]> = [[1, 1], [-1, 1], [1, -1], [-1, -1]];
      const selects: ProgramOp[] = corners.map(([su, sv]) => ({
        tool: "select_edge",
        args: { part_id: `$${at}.part_id`, curve_kind: "line", direction: normal, extremal: "most_along", along: tidy(add(scale(u, su), scale(w, sv))) },
      }));
      const fillet: ProgramOp = {
        tool: "fillet_edges",
        args: { part_id: `$${at}.part_id`, radius: n("corner_radius"), edge_ids: corners.map((_, i) => `$${at + 1 + i}.edge_id`) },
      };
      return { ops: [box, ...selects, fillet], solid: 5 };
    }
    case "cylinder":
      return { ops: [{ tool: "create_cylinder", args: { center: v("center"), axis: (s.axis as V3 | undefined) ?? [0, 0, 1], radius: n("radius"), height: n("height") } }], solid: 0 };
    case "cone":
      return {
        ops: [{ tool: "create_cone", args: { center: v("center"), axis: (s.axis as V3 | undefined) ?? [0, 0, 1], base_radius: n("base_radius"), top_radius: n("top_radius"), height: n("height") } }],
        solid: 0,
      };
    case "rib": {
      const a = v("leg_a");
      const b = v("leg_b");
      const u = unit(a);
      const w = unit(sub(b, scale(u, dot(b, u))));
      const nn = cross(u, w);
      const ht = n("thickness") / 2;
      const points = [[0, 0], [r9(norm(a)), 0], [r9(dot(b, u)), r9(dot(b, w))]];
      return {
        ops: [
          { tool: "psketch_begin", args: {} },
          { tool: "psketch_add_entity", args: { csketch_id: `$${at}.csketch_id`, kind: "polyline", params: { points, closed: true } } },
          {
            tool: "psketch_extrude",
            args: { csketch_id: `$${at}.csketch_id`, distance: n("thickness"), plane: { origin: tidy(sub(v("origin"), scale(nn, ht))), u_axis: tidy(u), v_axis: tidy(w) } },
          },
        ],
        solid: 2,
      };
    }
    case "slot": {
      const dir = v("dir");
      const normal = v("normal");
      const across = tidy(cross(normal, dir));
      const hl = (n("length") - n("width")) / 2;
      const r = n("width") / 2;
      const c = v("center");
      return {
        ops: [
          { tool: "create_box", args: { plane: { origin: [0, 0, 0], u_axis: dir, v_axis: across }, center: c, width: r9(2 * hl), depth: n("width"), height: n("depth") } },
          { tool: "create_cylinder", args: { center: tidy(add(c, scale(dir, hl))), axis: normal, radius: r9(r), height: n("depth") } },
          { tool: "create_cylinder", args: { center: tidy(add(c, scale(dir, -hl))), axis: normal, radius: r9(r), height: n("depth") } },
          { tool: "boolean_many", args: { op: "union", base: `$${at}.object_uuid`, tools: [`$${at + 1}.object_uuid`, `$${at + 2}.object_uuid`] } },
        ],
        solid: 3,
      };
    }
  }
}

const BOOLEAN_OP = { union: "union", subtract: "difference", intersect: "intersection" } as const;

/**
 * The cad_program ops that build `recipe` one step per kernel verb: the first
 * shape is the body, each later shape is made and then combined with the
 * body by one `boolean`. A blend cannot be planned statically -- its junction
 * edges exist only after the union -- so a recipe with one is refused here
 * with the procedure to follow instead.
 */
export function recipeToProgram(recipe: ConceptRecipe): ConceptProgram {
  const blended = recipe.steps.findIndex((s) => s.blend !== undefined);
  if (blended >= 0) {
    return {
      refused: true,
      reason:
        `step ${blended} carries a blend: run the program up to that union, name every junction edge it made ` +
        "(select_edge, convexity concave, once per edge), fillet_edges them at the blend radius, then continue -- " +
        "and if any edge cannot be named or the fillet refuses, refuse the build with that reason",
    };
  }
  const ops: ProgramOp[] = [];
  let body = -1;
  recipe.steps.forEach((step, i) => {
    const made = shapeOps(step.shape, ops.length);
    const solid = ops.length + made.solid;
    ops.push(...made.ops);
    if (i === 0) {
      body = solid;
      return;
    }
    ops.push({ tool: "boolean", args: { op: BOOLEAN_OP[step.op], object_a: `$${body}.object_uuid`, object_b: `$${solid}.object_uuid` } });
    body = ops.length - 1;
  });
  return { ops };
}
