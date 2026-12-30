/** Modification tools — shell, blends, booleans (single + batch), transform, delete. */

import type { ToolHost } from "../registry.js";
import { z } from "zod";
import { api, ok, fail, okp, stepOf, withStructured, CONFIRM, confirmationRequired, perceive, compactVerdict, perceptionField, placement, newestPartId, uuidForPart, allEdgeIds, resolvePartRef, resolvePartRefs, PlaneSchema, resolvePlane, cross3, unit3, PART_ID_DOC, UUID_NOTE } from "../core.js";
import { typedErrorResult } from "../gates.js";
import { beginBatch, type Batch, type BatchUndo } from "../program_rollback.js";

/**
 * Shared schema field for every op that stacks work onto an existing solid.
 * The backend's unsound-base gate (`api-server/src/main.rs::
 * refuse_unsound_base`; `export_soundness_gate` for exports) refuses such an
 * op when the base's live kernel verdict is sound==false — UNLESS the request
 * carries this flag, which exists for deliberate repair flows (a boolean used
 * to heal an open shell, a rebuild from a known-good state). Since 2026-12-04
 * the MCP pre-flight (gates.ts `BASE_REFS`) runs only for the tools the
 * backend does not cover the same way (drill_pattern, make_drawing) and reads
 * the flag there too. Each handler below forwards it only when the caller
 * actually passed `true` — never defaulted onto a call that omitted it.
 */
export const ACK_UNSOUND = z
  .boolean()
  .optional()
  .describe(
    "repair-flow override: proceed although the base solid's live kernel " +
      "verdict is unsound (otherwise refused)",
  );

/**
 * Why a batch step halted, given what `perceive()` returned for it: a
 * certified UNSOUND verdict, or NO verdict at all — perception unavailable
 * (`perceptionField` names the stated reason: timeout, network error,
 * autoverify disabled) or a response that stated no `sound`. Only a certified
 * `sound: true` lets a batch continue.
 */
function stepHaltReason(p: any, noun: "base" | "part"): string {
  if (p?.sound === false) return `left the ${noun} UNSOUND — ${compactVerdict(p)}`;
  return `could not be certified, so the batch stopped here — ${perceptionField(p)}`;
}

/**
 * Stop a batch: take back what it did (`program_rollback.ts` `beginBatch`) and
 * say so. An unsound step the caller accepted in advance (`acknowledge_unsound`)
 * is kept, with the steps before it. `live` is what still stands when the
 * steps were not taken back; after a rollback those ids name nothing.
 */
async function haltBatch(
  batch: Batch,
  applied: number,
  acceptedUnsound: boolean,
  halt: Record<string, unknown>,
  live: Record<string, unknown>,
) {
  const undo: BatchUndo | null = acceptedUnsound ? null : await batch.takeBack(applied);
  return typedErrorResult({ ...halt, ...(undo?.rolled_back ? {} : live), ...(undo ?? {}) });
}

/** A batch step the server refused: its own typed error, plus what became of
 *  the steps before it. */
async function failBatch(e: unknown, batch: Batch | null, applied: number) {
  const result = fail(e);
  if (batch === null || applied === 0) return result;
  const undo = await batch.takeBack(applied);
  if (undo === null) return result;
  result.content.push({ type: "text", text: undo.rollback });
  result.structuredContent = { ...(result.structuredContent ?? {}), ...undo };
  return result;
}

/**
 * The fillet result's account of the work, read off the server's answer —
 * `filleted_edges` is the kernel's report of the edges a blend face was built
 * for, `skipped_edges` the edges it did not round with each typed reason.
 * Never the request: echoing the edge_ids sent made a skipped edge look
 * rounded (NIST CTC 01, defect d). A server that states no report gets
 * `null`, not a guess.
 */
export function filletEcho(r: any): { filleted_edges: number[] | null; skipped_edges: unknown[] } {
  return {
    filleted_edges: Array.isArray(r?.filleted_edges) ? r.filleted_edges : null,
    skipped_edges: Array.isArray(r?.skipped_edges) ? r.skipped_edges : [],
  };
}

export function registerModifyTools(server: ToolHost) {
  server.tool(
    "delete_part",
    "Delete one part (timeline-recorded, undo-safe). WARNING: kernel part ids " +
      "RENUMBER after deletion — re-run list_parts before further deletes.",
    { part_id: z.number().int().describe("part id (list_parts)") },
    async ({ part_id }) => {
      try {
        return ok(await api("DELETE", `/api/agent/parts/${part_id}`));
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "clear_parts",
    "Delete EVERY part (each deletion timeline-recorded, undo-safe). Safe to " +
      "build immediately after.",
    { confirm: CONFIRM },
    async ({ confirm }) => {
      if (confirm !== true) return confirmationRequired("clear_parts", "deletes every part in the scene");
      try {
        return ok(await api("DELETE", "/api/agent/parts"));
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "shell",
    "HOLLOW a solid to a constant wall thickness (wall grows inward), opening " +
      "the listed cap faces. Identity-preserving (same uuid). Shelling can leave " +
      "a self-intersecting or open wall — ALWAYS verify_part.",
    {
      part_id: z.number().int().optional().describe("integer part_id of the solid to hollow; or object (its object_uuid)"),
      object: z.string().uuid().optional().describe("object_uuid of the solid to hollow; or part_id"),
      thickness: z.number().describe("inward wall thickness (mm); must be non-zero"),
      faces_to_remove: z
        .array(z.number().int().nonnegative())
        .default([])
        .describe(
          "cap face ids to open (from select_face or a render 'ids' legend); " +
            "[] = fully closed void (rarely the intent)",
        ),
      acknowledge_unsound: ACK_UNSOUND,
    },
    async ({ part_id: given_part_id, object: given_object, thickness, faces_to_remove, acknowledge_unsound }) => {
      try {
        const ref = await resolvePartRef("shell", "object", given_part_id, given_object);
        if (!ref.ok) return typedErrorResult(ref.payload);
        const object = ref.object_uuid;
        const r = await api("POST", "/api/geometry/shell", {
          object,
          thickness,
          faces_to_remove,
          ...(acknowledge_unsound ? { acknowledge_unsound: true } : {}),
        });
        const part_id = r.solid_id ?? (await newestPartId());
        return await okp(
          {
            object_uuid: r.object?.id ?? object, // identity-preserving: same uuid
            part_id,
            ...stepOf(r),
            triangles: r?.stats?.triangle_count ?? null,
            placement: part_id !== null ? await placement(part_id) : null,
          },
          part_id,
        );
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "fillet_edges",
    "ROUND (fillet) edges with a constant radius, or with faces a ball over the " +
      "face between two others (full round). Identity-preserving. With " +
      "edge_ids, every listed edge is rounded or the call is refused naming each " +
      "edge it cannot build and why. OMIT edge_ids to blend ALL edges: edges it " +
      "cannot build are skipped, not refused, and come back in skipped_edges with " +
      "reasons. filleted_edges lists only the edges actually rounded. Check the " +
      "returned verdict before trusting it.",
    {
      part_id: z.number().int().describe(PART_ID_DOC),
      radius: z
        .number()
        .positive()
        .optional()
        .describe("fillet radius (mm); omit with reach or for a full round"),
      edge_ids: z
        .array(z.number().int().nonnegative())
        .optional()
        .describe(
          "edges to round (from select_edge or a render 'ids' legend); omit for ALL edges",
        ),
      faces: z
        .array(z.number().int().nonnegative())
        .min(2)
        .max(3)
        .optional()
        .describe(
          "instead of edge_ids: the 2 faces to round between; or 3, the one between in the " +
            "middle, and no radius for a full round",
        ),
      section: z
        .enum(["circular", "conic", "curvature_continuous"])
        .optional()
        .describe("cross-section (default circular); conic needs rho"),
      rho: z.number().optional().describe("conic fullness, 0 to 1 (0.5 = parabola)"),
      center_radius: z
        .number()
        .positive()
        .optional()
        .describe("curvature_continuous: radius at the middle of the section (mm)"),
      reach: z
        .number()
        .positive()
        .optional()
        .describe("size by the distance to where the round meets each face, instead of radius (mm)"),
      setback: z
        .number()
        .positive()
        .optional()
        .describe("where three edges meet: start the corner patch this far along each edge (mm)"),
      mixed_corner: z
        .enum(["hollow", "raised"])
        .optional()
        .describe(
          "shape where convex and concave edges meet at one vertex: hollow (default) or raised",
        ),
      acknowledge_unsound: ACK_UNSOUND,
    },
    async ({ part_id, radius, edge_ids, faces, section, rho, center_radius, reach, setback, mixed_corner, acknowledge_unsound }) => {
      try {
        const object = await uuidForPart(part_id);
        const listed = edge_ids && edge_ids.length > 0 ? edge_ids : undefined;
        const allEdges = !listed && !faces;
        // With faces the kernel finds the edges itself; both given is refused there.
        const edges = listed ?? (faces ? undefined : await allEdgeIds(part_id));
        // `all_edges` opts the kernel into "round what it can": edges incident to
        // a corner whose patch synthesis is unimplemented are SKIPPED (not a
        // whole-op refusal). Explicit `edge_ids` keep the honest-refuse contract.
        const r = await api("POST", "/api/geometry/fillet", {
          object,
          edges,
          radius,
          faces,
          section,
          rho,
          center_radius,
          reach,
          setback,
          all_edges: allEdges,
          ...(mixed_corner ? { mixed_corner } : {}),
          ...(acknowledge_unsound ? { acknowledge_unsound: true } : {}),
        });
        const id = r.solid_id ?? part_id;
        return await okp(
          {
            object_uuid: r.object?.id ?? object, // identity-preserving: same uuid
            part_id: id,
            ...stepOf(r),
            // What the kernel BUILT, from its own report — never the request.
            // An explicit list that cannot build every edge is refused by the
            // kernel naming each edge; the ALL-edges mode returns the edges it
            // could not round, each with its reason, in skipped_edges.
            ...filletEcho(r),
            // A face that had to be fitted: how far off its shape at most (mm).
            ...(typeof r?.deviation === "number" ? { deviation: r.deviation } : {}),
            all_edges: allEdges,
            triangles: r?.stats?.triangle_count ?? null,
            placement: id !== null ? await placement(id) : null,
          },
          id,
        );
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "chamfer_edges",
    "BEVEL (chamfer) edges with a flat set back the same distance on each adjacent " +
      "face. Identity-preserving. OMIT edge_ids to chamfer ALL edges. Chamfers " +
      "can self-intersect at tight corners — check the returned verdict.",
    {
      part_id: z.number().int().describe(PART_ID_DOC),
      distance: z
        .number()
        .positive()
        .optional()
        .describe("setback distance on each face (mm), for every edge"),
      distances: z
        .array(z.number().positive())
        .optional()
        .describe("instead of distance: one per edge_ids entry, in the same order (mm)"),
      edge_ids: z
        .array(z.number().int().nonnegative())
        .optional()
        .describe(
          "edges to bevel (from select_edge or a render 'ids' legend); omit for ALL edges",
        ),
      acknowledge_unsound: ACK_UNSOUND,
    },
    async ({ part_id, distance, distances, edge_ids, acknowledge_unsound }) => {
      try {
        const object = await uuidForPart(part_id);
        const edges =
          edge_ids && edge_ids.length > 0 ? edge_ids : await allEdgeIds(part_id);
        const r = await api("POST", "/api/geometry/chamfer", {
          object,
          edges,
          distance,
          distances,
          ...(acknowledge_unsound ? { acknowledge_unsound: true } : {}),
        });
        const id = r.solid_id ?? part_id;
        return await okp(
          {
            object_uuid: r.object?.id ?? object, // identity-preserving: same uuid
            part_id: id,
            ...stepOf(r),
            chamfered_edges: edges,
            all_edges: !(edge_ids && edge_ids.length > 0),
            triangles: r?.stats?.triangle_count ?? null,
            placement: id !== null ? await placement(id) : null,
          },
          id,
        );
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "extrude_face",
    "Move one flat face of a part straight along its normal and take the walls " +
      "round it along: a positive distance adds material, a negative one removes " +
      "it. Thickens or thins a plate, lengthens a boss, deepens a pocket floor " +
      "(negative there) without a sketch or a cutting body. The new walls are " +
      "straight, also beside walls that lean. Refused when nothing would be " +
      "left of the part. Identity-preserving. Check the returned verdict.",
    {
      part_id: z.number().int().optional().describe("integer part_id (list_parts); or object_uuid"),
      object_uuid: z.string().uuid().optional().describe("the part's object_uuid; or part_id"),
      face_id: z
        .number()
        .int()
        .nonnegative()
        .describe("the flat face to move (from select_face or a render 'ids' legend)"),
      distance: z
        .number()
        .refine((d) => d !== 0, "distance must not be 0")
        .describe("how far (mm): positive out of the part, negative into it"),
      acknowledge_unsound: ACK_UNSOUND,
    },
    async ({ part_id, object_uuid, face_id, distance, acknowledge_unsound }) => {
      try {
        const ref = await resolvePartRef("extrude_face", "object_uuid", part_id, object_uuid);
        if (!ref.ok) return typedErrorResult(ref.payload);
        const r = await api("POST", "/api/geometry/face/extrude", {
          object_uuid: ref.object_uuid,
          face_id,
          distance,
          ...(acknowledge_unsound ? { acknowledge_unsound: true } : {}),
        });
        const id = r.solid_id ?? part_id ?? null;
        return await okp(
          {
            object_uuid: r.object?.id ?? ref.object_uuid, // identity-preserving: same uuid
            part_id: id,
            ...stepOf(r),
            moved_face: face_id,
            distance,
            triangles: r?.stats?.triangle_count ?? null,
            placement: id !== null ? await placement(id) : null,
          },
          id,
        );
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "boolean",
    "Combine two solids, each named by object_uuid or part_id. Both inputs " +
      "are CONSUMED: the result is a NEW solid with a NEW object_uuid + " +
      "part_id (in this call's result); the inputs' ids are dead — chain " +
      "later ops off the RESULT's ids. ALWAYS verify_part after " +
      "differences (bores/slots can leave open faces). Many tools against " +
      "one base: boolean_many.",
    {
      op: z
        .enum(["union", "difference", "intersection"])
        .describe("difference cuts b out of a"),
      object_a: z.string().uuid().optional().describe("base solid's object_uuid"),
      part_id_a: z.number().int().optional().describe("or the base's part_id"),
      object_b: z.string().uuid().optional().describe("tool solid's object_uuid"),
      part_id_b: z.number().int().optional().describe("or the tool's part_id"),
      acknowledge_unsound: ACK_UNSOUND,
    },
    async ({ op, object_a: given_a, part_id_a, object_b: given_b, part_id_b, acknowledge_unsound }) => {
      try {
        const a = await resolvePartRef("boolean", "object_a", part_id_a, given_a, "part_id_a");
        if (!a.ok) return typedErrorResult(a.payload);
        const b = await resolvePartRef("boolean", "object_b", part_id_b, given_b, "part_id_b");
        if (!b.ok) return typedErrorResult(b.payload);
        const object_a = a.object_uuid;
        const object_b = b.object_uuid;
        const r = await api("POST", "/api/geometry/boolean", {
          operation: op,
          object_a,
          object_b,
          ...(acknowledge_unsound ? { acknowledge_unsound: true } : {}),
        });
        const part_id = await newestPartId();
        return await okp(
          {
            object_uuid: r.object?.id ?? null,
            part_id,
            ...stepOf(r),
            consumed: r.consumed ?? [object_a, object_b],
            placement: part_id !== null ? await placement(part_id) : null,
          },
          part_id,
        );
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "part_rename",
    "Name a solid — the ONLY way to say what a result IS. Every solid-producing " +
      "call takes a `name` EXCEPT the one that makes the deliverable: a boolean's " +
      "result inherits its base's name, so an unnamed base propagates namelessness " +
      "through every cut and the part you actually shipped ends up as `solid_11` " +
      "while the cutters you threw away are called `circlip_groove_cutter`. Call " +
      "this on the RESULT after a boolean to say what the geometry became. Name " +
      "the part by part_id OR object_uuid (one is enough; both must agree). " +
      "Writes Solid::name durably (`POST /api/parts/uuid/{uuid}/name`), the single " +
      "name source every reader derives from — model tree, part list, drawings.",
    {
      part_id: z
        .number()
        .int()
        .optional()
        .describe("integer part_id of the solid to name (list_parts) — for a boolean, the RESULT's; or give object_uuid"),
      object_uuid: z
        .string()
        .uuid()
        .optional()
        .describe(`object_uuid of the solid to name — for a boolean, the RESULT's uuid, not an operand's (operands are consumed); or give part_id`),
      name: z
        .string()
        .describe("what this solid IS, in the vocabulary of the design — 'piston body', 'ring groove z55'. Trimmed server-side; non-empty; ≤200 chars"),
    },
    async ({ part_id, object_uuid, name }) => {
      try {
        const ref = await resolvePartRef("part_rename", "object_uuid", part_id, object_uuid);
        if (!ref.ok) return typedErrorResult(ref.payload);
        const r = await api(
          "POST",
          `/api/parts/uuid/${encodeURIComponent(ref.object_uuid)}/name`,
          { name },
        );
        return ok(r);
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "boolean_many",
    "BATCH boolean: apply MANY tool solids against one base sequentially in a " +
      "single MCP call (union many bodies into one solid, or cut many tools out " +
      "of one) — each named by object_uuid or part_id. The backend still runs ONE boolean mutation + ONE " +
      "certification PER tool (N tools = N backend ops; the saving is MCP " +
      "turns, not kernel work). The batch HALTS at the first unsound step (an " +
      "ERROR naming the tool) and is undone whole. The base keeps its uuid; " +
      "consumed tools are gone.",
    {
      op: z.enum(["union", "difference"]).describe("operation applied at each step"),
      base: z.string().uuid().optional().describe("object_uuid of the base solid (kept); or base_part_id"),
      base_part_id: z.number().int().optional().describe("integer part_id of the base; or base (its object_uuid)"),
      tools: z
        .array(z.string().uuid())
        .max(64)
        .optional()
        .describe("object_uuids applied in order; all consumed; or tool_part_ids"),
      tool_part_ids: z
        .array(z.number().int())
        .max(64)
        .optional()
        .describe("integer part_ids applied in order (resolved before step 1); or tools"),
      acknowledge_unsound: ACK_UNSOUND,
    },
    async ({ op, base: given_base, base_part_id, tools: given_tools, tool_part_ids, acknowledge_unsound }) => {
      let batch: Batch | null = null;
      let applied = 0;
      try {
        const b = await resolvePartRef("boolean_many", "base", base_part_id, given_base, "base_part_id");
        if (!b.ok) return typedErrorResult(b.payload);
        const base = b.object_uuid;
        // Every tool is resolved BEFORE step 1: part_ids renumber after each
        // boolean, uuids do not.
        const t = await resolvePartRefs("boolean_many", "tools", "tool_part_ids", tool_part_ids, given_tools);
        if (!t.ok) return typedErrorResult(t.payload);
        if (t.object_uuids === undefined) {
          return typedErrorResult({
            refused: true,
            error_code: "missing_part_ref",
            reason: "boolean_many needs at least one tool: tools (object_uuids) or tool_part_ids (integer part_ids).",
            retryable: false,
          });
        }
        const tools = t.object_uuids;
        batch = await beginBatch();
        let lastId: number | null = null;
        // The LAST boolean's timeline step: the part at that step is the result.
        let step: { sequence?: number } = {};
        for (let i = 0; i < tools.length; i++) {
          // NO `fast: true`: the step's own response carries the FULL
          // certificate, which the perceive() below reuses from the stash —
          // ONE certification per step, under the op's own timeout. (With
          // `fast: true` the response carried only the seed, and the gate read
          // B-Rep validity as the verdict.)
          // acknowledge_unsound is forwarded on EVERY step: the backend gate
          // runs per-call on /api/geometry/boolean and gates BOTH operands, so
          // an acknowledged repair must carry the flag on each step, not just
          // the first.
          step = stepOf(
            await api("POST", "/api/geometry/boolean", {
              operation: op,
              object_a: base,
              object_b: tools[i],
              ...(acknowledge_unsound ? { acknowledge_unsound: true } : {}),
            }),
          );
          applied += 1;
          lastId = await newestPartId();
          const p = await perceive(lastId);
          if (!p || p.sound !== true) {
            // A HALT: the call did not do what was asked, so its steps are
            // taken back. A step with NO verdict (perception unavailable, or a
            // response that stated none) halts too: an uncertified step is not
            // a pass.
            return await haltBatch(
              batch,
              applied,
              acknowledge_unsound === true && p?.sound === false,
              {
                object_uuid: base,
                completed: i + 1,
                of: tools.length,
                halted: `step ${i + 1} (${tools[i]}) ${stepHaltReason(p, "base")}`,
              },
              { part_id: lastId, ...step },
            );
          }
        }
        const p = await perceive(lastId);
        return ok({
          object_uuid: base,
          part_id: lastId,
          ...step,
          completed: tools.length,
          of: tools.length,
          placement: lastId !== null ? await placement(lastId) : null,
          // #37: never a bare null — perceptionField() names WHY when `p` is
          // falsy (timeout / network error / no part id) instead of silently
          // omitting the reason.
          perception: perceptionField(p),
        });
      } catch (e) {
        return await failBatch(e, batch, applied);
      }
    },
  );

  server.tool(
    "drill_pattern",
    "ONE-CALL bolt-circle: create `count` bore cylinders on a ring of radius " +
      "`ring_r` and subtract them from a target in one call. Ring is centred at " +
      "world `center` (REQUIRED for any part not at the origin — standard planes " +
      "pass through [0,0,0]), else cx,cy on `plane`; bores run along `axis` " +
      "(default plane normal) — size `depth`/`z_offset` to OVERSHOOT both faces. " +
      "REFUSES overlapping adjacent holes up front (chord spacing must exceed " +
      "2·hole_r). Certified per hole; halts on the first unsound hole with an " +
      "ERROR result {halted, holes_completed} and is undone whole. ONE MCP " +
      "call, but the backend runs TWO mutations + a certification PER hole " +
      "(cylinder then subtract — `count` holes = 2·count backend ops).",
    {
      part_id: z.number().int().optional().describe("integer part_id of the solid to drill; or object (its object_uuid)"),
      object: z.string().uuid().optional().describe("object_uuid of the solid to drill; or part_id"),
      plane: PlaneSchema.default("xy").describe("ring plane when center/axis omitted"),
      center: z
        .array(z.number()).length(3)
        .optional()
        .describe("world ring centre [x,y,z] mm — REQUIRED off-origin; overrides plane origin (cx/cy still add)"),
      axis: z
        .array(z.number()).length(3)
        .optional()
        .describe("world bore direction [x,y,z]; overrides plane normal"),
      cx: z.number().default(0).describe("ring-centre u offset (mm)"),
      cy: z.number().default(0).describe("ring-centre v offset (mm)"),
      count: z.number().int().min(1).max(64).describe("number of holes"),
      ring_r: z.number().positive().describe("radius the hole centres sit on (mm)"),
      hole_r: z.number().positive().describe("bore radius (mm)"),
      depth: z.number().positive().describe("bore length (mm); overshoot the part"),
      z_offset: z.number().default(-1).describe("bore start along normal (mm); −1 = 1mm under plane"),
      start_angle_deg: z.number().default(0).describe("first hole angle about the ring (degrees)"),
      acknowledge_unsound: ACK_UNSOUND,
    },
    async ({
      part_id: given_part_id,
      object: given_object,
      plane,
      center,
      axis,
      cx,
      cy,
      count,
      ring_r,
      hole_r,
      depth,
      z_offset,
      start_angle_deg,
      acknowledge_unsound,
    }) => {
      let batch: Batch | null = null;
      let applied = 0;
      try {
        const ref = await resolvePartRef("drill_pattern", "object", given_part_id, given_object);
        if (!ref.ok) return typedErrorResult(ref.payload);
        const object = ref.object_uuid;
        // The same guard the kernel's exploration recipe uses: adjacent holes
        // whose chord spacing is below 2·hole_r intersect each other, and the
        // resulting cyl∩cyl saddle boolean is a known open kernel bug — refuse
        // loudly instead of hanging.
        if (count >= 2) {
          const spacing = 2 * ring_r * Math.sin(Math.PI / count);
          if (spacing <= 2 * hole_r) {
            return fail(
              new Error(
                `REFUSED: ${count} holes of r=${hole_r} on a ring of r=${ring_r} ` +
                  `are spaced ${spacing.toFixed(3)} < 2·r=${(2 * hole_r).toFixed(3)} ` +
                  `(adjacent holes intersect). Reduce count/hole_r or grow ring_r.`,
              ),
            );
          }
        }
        const p = resolvePlane(plane);
        // World-space pattern frame. `center` overrides the plane origin and
        // `axis` overrides the plane normal — WITHOUT these overrides every
        // standard plane passes through the WORLD ORIGIN, and a caller-sent
        // `center` used to be silently STRIPPED by the schema (zod drops
        // unknown keys), so off-origin parts got their bolt ring drilled
        // around [0,0,0] and missed entirely (confirmed live 2026-07-18).
        let o = p.o;
        let u = p.u;
        let v = p.v;
        let n = unit3(cross3(p.u, p.v));
        if (axis) {
          n = unit3(axis);
          // Ring basis ⊥ the bore direction: seed with the world axis least
          // parallel to `n` so the cross product never degenerates.
          const ax = Math.abs(n[0]);
          const ay = Math.abs(n[1]);
          const az = Math.abs(n[2]);
          const seed =
            ax <= ay && ax <= az ? [1, 0, 0] : ay <= az ? [0, 1, 0] : [0, 0, 1];
          u = unit3(cross3(seed, n));
          v = cross3(n, u);
        }
        if (center) o = center;
        batch = await beginBatch();
        const bores: string[] = [];
        const boreCenters: number[][] = [];
        for (let k = 0; k < count; k++) {
          const th = ((start_angle_deg + (360 * k) / count) * Math.PI) / 180;
          const hx = cx + ring_r * Math.cos(th);
          const hy = cy + ring_r * Math.sin(th);
          const boreCenter = [0, 1, 2].map(
            (i) => o[i] + hx * u[i] + hy * v[i] + z_offset * n[i],
          );
          // fast:true — bore blanks are analytic primitives; the difference
          // step's perceive() certifies the merged result that actually matters.
          const r = await api("POST", "/api/geometry/cylinder", {
            center: boreCenter,
            axis: n,
            radius: hole_r,
            height: depth,
            name: `bore ${k + 1}/${count}`,
            fast: true,
          });
          applied += 1;
          const uuid = r.object?.id;
          if (!uuid) throw new Error(`bore ${k + 1}/${count}: no uuid returned`);
          bores.push(uuid);
          boreCenters.push(boreCenter);
        }
        let lastId: number | null = null;
        // The LAST subtract's timeline step: the part at that step has every hole.
        let step: { sequence?: number } = {};
        for (let k = 0; k < bores.length; k++) {
          // NO `fast: true`: the response carries the FULL certificate, which
          // perceive() below reuses — the single per-hole cert gate.
          // A bore that misses the target surfaces the backend's typed
          // boolean_disjoint refusal — re-throw it naming WHICH hole missed
          // and where it was placed, so the agent can fix center/axis.
          try {
            step = stepOf(
              await api("POST", "/api/geometry/boolean", {
                operation: "difference",
                object_a: object,
                object_b: bores[k],
                ...(acknowledge_unsound ? { acknowledge_unsound: true } : {}),
              }),
            );
          } catch (e) {
            const msg = e instanceof Error ? e.message : String(e);
            const at = boreCenters[k].map((c) => c.toFixed(3)).join(", ");
            throw new Error(
              `hole ${k + 1}/${count} at [${at}] failed: ${msg}`,
            );
          }
          applied += 1;
          lastId = await newestPartId();
          const pv = await perceive(lastId);
          if (!pv || pv.sound !== true) {
            // A HALT: the holes drilled and the bore cylinders still standing
            // are taken back. No verdict halts too.
            return await haltBatch(
              batch,
              applied,
              acknowledge_unsound === true && pv?.sound === false,
              {
                object_uuid: object,
                holes_completed: k + 1,
                of: count,
                halted: `hole ${k + 1} ${stepHaltReason(pv, "part")}`,
              },
              { part_id: lastId, ...step },
            );
          }
        }
        const pv = await perceive(lastId);
        return ok({
          object_uuid: object,
          part_id: lastId,
          ...step,
          holes: count,
          placement: lastId !== null ? await placement(lastId) : null,
          // #37: never a bare null — perceptionField() names WHY when `pv` is
          // falsy (this is exactly the bug that was hit here: a sequential
          // per-hole perceive() occasionally missed the short ambient timeout
          // window and returned undefined, which used to render as a silent
          // `"perception": null`).
          perception: perceptionField(pv),
        });
      } catch (e) {
        return await failBatch(e, batch, applied);
      }
    },
  );

  server.tool(
    "transform",
    "Move and/or rotate a solid IN PLACE by its object_uuid or part_id (identity " +
      "preserved — same uuid). Rotation (about optional center, default origin) " +
      "applies first, then translation.",
    {
      part_id: z.number().int().optional().describe("integer part_id of the solid to move; or object (its object_uuid)"),
      object: z.string().uuid().optional().describe("object_uuid of the solid to move; or part_id"),
      translation: z
        .array(z.number()).length(3)
        .optional()
        .describe("[dx, dy, dz] world-space offset (mm)"),
      rotation: z
        .object({
          axis: z
            .array(z.number()).length(3)
            .describe("rotation axis direction [x,y,z]"),
          angle_deg: z.number().describe("rotation angle in DEGREES"),
          center: z
            .array(z.number()).length(3)
            .optional()
            .describe("pivot point [x,y,z] mm; default origin"),
        })
        .optional()
        .describe("optional rotation; applied before translation"),
      acknowledge_unsound: ACK_UNSOUND,
    },
    async ({ part_id: given_part_id, object: given_object, translation, rotation, acknowledge_unsound }) => {
      try {
        if (!translation && !rotation) {
          return fail(new Error("provide translation and/or rotation"));
        }
        const ref = await resolvePartRef("transform", "object", given_part_id, given_object);
        if (!ref.ok) return typedErrorResult(ref.payload);
        const object = ref.object_uuid;
        const body: any = { object };
        if (translation) body.translation = translation;
        if (rotation) {
          body.rotation = {
            axis: rotation.axis,
            angle: (rotation.angle_deg * Math.PI) / 180,
            ...(rotation.center ? { center: rotation.center } : {}),
          };
        }
        if (acknowledge_unsound) body.acknowledge_unsound = true;
        const r = await api("POST", "/api/geometry/transform", body);
        // The route answers the moved solid's id AND its certificate
        // (`perception`, from `certified_response`). The verdict line rides
        // in the text like every other mutating tool's (okp reuses the
        // embedded certificate, no second fetch); the whole certificate
        // rides in structuredContent. Before 2026-11-18 both were dropped
        // and the tool answered `moved: true` (MCP_AUDIT.md 1.6).
        const partId = typeof r?.solid_id === "number" ? r.solid_id : null;
        const result = await okp(
          { object_uuid: r?.object ?? object, part_id: partId, ...stepOf(r), moved: true },
          partId,
        );
        const shown = withStructured(result);
        return {
          ...shown,
          structuredContent: { ...(shown.structuredContent ?? {}), certificate: r?.perception ?? null },
        };
      } catch (e) {
        return fail(e);
      }
    },
  );
}
