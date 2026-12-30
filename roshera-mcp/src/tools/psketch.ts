/** Parametric sketching (csketch — constraint-solver backed). */

import type { ToolHost } from "../registry.js";
import { z } from "zod";
import { api, ok, fail, okp, newestPartId, withStructured, resolvePartRef, stepOf } from "../core.js";
import { typedErrorResult } from "../gates.js";

/** Wire shape of a sketch plane: a standard-plane string or a custom
 * orthonormal frame (as returned by psketch_plane_from_face). The
 * backend REFUSES non-orthonormal custom frames typed (a skewed frame
 * would silently shear the profile) — do not hand-build one unless the
 * axes are unit-length and perpendicular. */
const planeSchema = z
  .union([
    z.enum(["xy", "xz", "yz"]),
    z.object({
      origin: z.array(z.number()).length(3).describe("plane-local (0,0) in world mm"),
      u_axis: z.array(z.number()).length(3).describe("unit sketch-X in world coords"),
      v_axis: z.array(z.number()).length(3).describe("unit sketch-Y in world coords"),
    }),
  ])
  .describe(
    "sketch plane: 'xy'|'xz'|'yz' or {origin,u_axis,v_axis} custom frame " +
      "(use psketch_plane_from_face for a face-anchored frame); default 'xy'",
  );

/**
 * How far |end - center| may differ from |start - center| (mm) for an arc
 * given by its endpoints. The arc's radius is |start - center|, so its far
 * end lands this far at most from the `end` given. Ten times tighter than the
 * sketch's profile-contact tolerance (`PROFILE_CONTACT_TOLERANCE` = 1e-6 mm,
 * geometry-engine sketch2d/profile_contacts.rs), so an end inside it still
 * joins the line that ends there.
 */
export const ARC_ENDPOINT_RADIUS_TOLERANCE = 1e-7;

/** What an arc given by endpoints became, echoed in the result. */
export interface ArcByEndpoints {
  center: [number, number];
  radius: number;
  /** CCW angles sent to the backend (radians); the arc runs CCW from start_angle to end_angle. */
  start_angle: number;
  end_angle: number;
  ccw: boolean;
  /** Which given point the backend arc starts at: `end` when ccw is false (the span is swapped). */
  starts_at: "start" | "end";
}

function point2(v: unknown): [number, number] | null {
  return Array.isArray(v) &&
    v.length === 2 &&
    typeof v[0] === "number" &&
    typeof v[1] === "number" &&
    Number.isFinite(v[0]) &&
    Number.isFinite(v[1])
    ? [v[0], v[1]]
    : null;
}

/**
 * An arc by {center, start, end, ccw?} (sketch coordinates, mm) → the
 * backend's centre-and-angles form. The angles come from `atan2` of the given
 * points, so the arc's ends reproduce `start` and `end` to rounding, instead
 * of the ~1e-5 mm an agent's hand-computed angles leave (pilot 2026-12-04, P5 /
 * K2: a closed arc+line loop read "Open").
 *
 * The backend (`csketch.rs::AddArcRequest`) takes the centre form
 * {cx, cy, radius, start_angle, end_angle} — always CCW — or ends ON existing
 * point entities {start, end: point-uuids}; it takes no endpoint coordinates,
 * so none are sent (an ignored field would be a pretence). `ccw: false` is
 * the same arc run the other way: the span is sent swapped, so the backend
 * arc starts at the given `end` (`starts_at` says so).
 *
 * Refused, typed: mixing this form with the centre-angle fields, a missing or
 * non-[x,y] point, an unknown field, a start on the centre, |end - center|
 * differing from |start - center| beyond `ARC_ENDPOINT_RADIUS_TOLERANCE`, and
 * start == end (a full circle is kind 'circle').
 */
export function arcFromEndpoints(
  params: Record<string, unknown>,
):
  | { ok: true; body: Record<string, number>; arc: ArcByEndpoints }
  | { ok: false; payload: Record<string, unknown> } {
  const refuse = (reason: string, details?: Record<string, unknown>) => ({
    ok: false as const,
    payload: {
      refused: true,
      error_code: "invalid_parameter",
      reason: `psketch_add_entity arc by endpoints: ${reason}`,
      hint:
        "give {center:[x,y], start:[x,y], end:[x,y], ccw?} alone; or {start,end point-uuids, radius} " +
        "to put the arc's ends on existing points; or {cx,cy,radius,start_angle,end_angle}.",
      ...(details ? { details } : {}),
      retryable: false,
    },
  });
  const allowed = new Set(["center", "start", "end", "ccw"]);
  const extra = Object.keys(params).filter((k) => !allowed.has(k));
  if (extra.length > 0) {
    return refuse(
      `'${extra.join("', '")}' cannot go with center/start/end (the radius and angles come from the points)`,
      { unexpected: extra },
    );
  }
  const center = point2(params.center);
  const start = point2(params.start);
  const end = point2(params.end);
  if (!center || !start || !end) {
    const bad = (["center", "start", "end"] as const).filter((k) => !point2(params[k]));
    return refuse(`${bad.join(", ")} must be [x, y] points of two finite numbers (sketch mm)`, {
      not_points: bad,
    });
  }
  if (params.ccw !== undefined && typeof params.ccw !== "boolean") {
    return refuse("ccw must be true or false (default true)");
  }
  const ccw = params.ccw !== false;
  const [cx, cy] = center;
  const radius = Math.hypot(start[0] - cx, start[1] - cy);
  const endRadius = Math.hypot(end[0] - cx, end[1] - cy);
  if (radius <= ARC_ENDPOINT_RADIUS_TOLERANCE) {
    return refuse("start lies on the center, so the arc has no radius", { radius });
  }
  if (Math.abs(endRadius - radius) > ARC_ENDPOINT_RADIUS_TOLERANCE) {
    return refuse(
      `start is ${radius} mm from the center but end is ${endRadius} mm from it ` +
        `(differ by ${Math.abs(endRadius - radius)} mm, more than ${ARC_ENDPOINT_RADIUS_TOLERANCE}); ` +
        "no circular arc about that center passes through both — fix the points or the center",
      { start_radius: radius, end_radius: endRadius },
    );
  }
  if (Math.hypot(end[0] - start[0], end[1] - start[1]) <= ARC_ENDPOINT_RADIUS_TOLERANCE) {
    return refuse("start and end are the same point; a full circle is kind 'circle'");
  }
  const aStart = Math.atan2(start[1] - cy, start[0] - cx);
  const aEnd = Math.atan2(end[1] - cy, end[0] - cx);
  const [start_angle, end_angle] = ccw ? [aStart, aEnd] : [aEnd, aStart];
  return {
    ok: true,
    body: { cx, cy, radius, start_angle, end_angle },
    arc: {
      center,
      radius,
      start_angle,
      end_angle,
      ccw,
      starts_at: ccw ? "start" : "end",
    },
  };
}

export function registerPsketchTools(server: ToolHost) {
  server.tool(
    "psketch_begin",
    "START a new PARAMETRIC sketch session (constraint-solver backed); " +
      "returns csketch_id. The sketch is pure 2D — its world placement is " +
      "chosen at psketch_extrude/psketch_revolve time via their `plane` " +
      "param (standard or custom/face-anchored frame). Opens the session " +
      "only — add geometry with psketch_add_entity, then psketch_constrain/" +
      "psketch_solve. Prefer over create_sketch for machine-precision solving, " +
      "and for many-vertex profiles: psketch_add_entity {kind:'polyline'} " +
      "takes a whole gear/cam/airfoil loop in one call.",
    {},
    async () => {
      try {
        const s = await api("POST", "/api/csketch", {});
        return ok({ csketch_id: s.id });
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "psketch_add_entity",
    "ADD an entity to a parametric sketch (after psketch_begin). Bulk " +
      "profiles: ONE kind:'polyline' {points:[[x,y]…], closed:true} per loop " +
      "(holes = more loops), then psketch_extrude. Never " +
      "loop kind:'point' for a profile. Arcs are arcs: evenly spaced " +
      "co-circular vertices are refused 422 faceted_arc (send " +
      "details.replace_with). Returns {id, entity_id}. kind→params (mm/radians): " +
      "spline {degree, control_point_ids:" +
      "[point-uuids]} (shared CPs: a solver citizen, clamped, ends on first/" +
      "last CP; optional weights[]); raw {degree, " +
      "control_points:[[x,y]…], knots[]} also accepted · circle {cx,cy,radius} " +
      "· arc {center:[x,y],start:[x,y],end:[x,y],ccw?} or {start,end " +
      "point-uuids,radius,ccw?,large_arc?} (PREFER both where an arc meets lines: exact " +
      "ends) or {cx,cy,radius,start_angle,end_angle} (CCW; ends drift ~1e-5) · " +
      "rectangle {x1,y1,x2,y2} · " +
      "line {start,end point-uuids} · point {x,y,fixed?}.",
    {
      csketch_id: z.string().uuid().describe("csketch id (psketch_begin)"),
      kind: z
        .enum([
          "point",
          "line",
          "circle",
          "arc",
          "rectangle",
          "polyline",
          "spline",
        ])
        .describe("entity type; see description for each type's params"),
      params: z
        .record(z.unknown())
        .describe("entity params for `kind` (see description); sketch-plane mm/radians"),
    },
    async ({ csketch_id, kind, params }) => {
      let body: Record<string, unknown> = params;
      let arc: ArcByEndpoints | undefined;
      if (kind === "arc" && "center" in params) {
        const resolved = arcFromEndpoints(params);
        if (!resolved.ok) return typedErrorResult(resolved.payload);
        arc = resolved.arc;
        body = resolved.body;
      }
      try {
        const r = await api("POST", `/api/csketch/${csketch_id}/${kind}`, body);
        // `entity_id` carries the same value as `id`: agents chaining in
        // cad_program reach for `$N.entity_id` (pilot 2026-12-04, twice a
        // whole program stopped on it). Both names, one value.
        return ok(arc ? { id: r.id, entity_id: r.id, arc } : { id: r.id, entity_id: r.id });
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "psketch_constrain",
    "Add a constraint to a parametric sketch. GEOMETRIC: Horizontal/Vertical/" +
      "Parallel/Perpendicular/Coincident/Collinear/Midpoint/PointOnCurve/" +
      "Tangent/Concentric/Equal/Symmetric (about a line). CONTINUITY: " +
      "SmoothTangent (G1), CurvatureContinuity (G2) between a curve pair; " +
      "CurvatureExtremum holds a spline point at the apex. DIMENSIONAL: " +
      "{Distance:80.0} mm / {Radius:6.0} / {Diameter:12.0} / {Length:40.0} / " +
      "{XCoordinate:x} / {YCoordinate:y} / {Angle:1.57} rad / {Curvature:k}; " +
      "inequalities {MinDistance:d} / {MaxDistance:d}. Unsupported kind/entity " +
      "pairings REFUSE typed (irreducible residual, 0 DOF removed) rather than " +
      "silently no-op — read psketch_certify after constraining.",
    {
      csketch_id: z.string().uuid().describe("csketch id (psketch_begin)"),
      constraint_type: z
        .record(z.unknown())
        .describe(
          "the constraint, e.g. {Horizontal:{}} or {Distance:80.0} (mm) / " +
            "{Angle:1.57} (radians) — see description",
        ),
      entities: z
        .array(z.record(z.string()))
        .describe("target entity refs, e.g. [{Line:uuid}] or [{Point:uuid},{Point:uuid}]"),
    },
    async ({ csketch_id, constraint_type, entities }) => {
      try {
        const r = await api("POST", `/api/csketch/${csketch_id}/constraint`, {
          id: crypto.randomUUID(),
          constraint_type,
          entities,
          priority: "High",
          status: "Satisfied",
          name: null,
        });
        return ok({ constraint_id: r.id });
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "psketch_solve",
    "Run the Newton-Raphson solver. Converged = all constraints hold, " +
      "rank pins every DOF. Returns status, violations, dof, certificate, points.",
    { csketch_id: z.string().uuid().describe("csketch id (psketch_begin)") },
    async ({ csketch_id }) => {
      try {
        const report = await api("POST", `/api/csketch/${csketch_id}/solve`, {});
        const summary = await api("GET", `/api/csketch/${csketch_id}`);
        // SK-C4: the verdict is rank-adjudicated server-side; hand the
        // agent the evidence behind it, not the status word alone.
        // `entities_skipped` (entities the solver did not handle) and
        // `dof.unverified_components` are what QUALIFY "converged": dropping
        // them reported a partial solve as a whole one (MCP_AUDIT.md 1.7).
        return withStructured(
          ok({
            status: report.status,
            violations: report.violations,
            entities_skipped: report.entities_skipped ?? [],
            dof: report.dof
              ? {
                  status: report.dof.status,
                  redundant: report.dof.redundant,
                  conflicts: report.dof.conflicts,
                  unsupported: report.dof.unsupported,
                  singular_configuration: report.dof.singular_configuration,
                  unverified_components: report.dof.unverified_components ?? [],
                }
              : null,
            certificate: report.certificate,
            points: summary.points,
          }),
        );
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "psketch_certify",
    "FULL certified-sketch verdict: solver status, per-constraint " +
      "satisfied/violated + residuals, per-entity constrainment (fully/under/" +
      "over + free DOFs), minimal conflict WITNESSES (QuickXplain names which " +
      "constraints fight), DOF summary, decomposition stats.",
    { csketch_id: z.string().uuid().describe("csketch id (psketch_begin)") },
    async ({ csketch_id }) => {
      try {
        const cert = await api("POST", `/api/csketch/${csketch_id}/certify`, {});
        return ok(cert);
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "psketch_dof",
    "DOF summary + per-entity constrainment: which entities are fully " +
      "constrained, which still move (and by how many DOFs), which are over-" +
      "constrained and via which constraint ids. Read before extruding — " +
      "'solved' is not 'fully defined'.",
    { csketch_id: z.string().uuid().describe("csketch id (psketch_begin)") },
    async ({ csketch_id }) => {
      try {
        const cert = await api("POST", `/api/csketch/${csketch_id}/certify`, {});
        return ok({
          constrainedness: cert.constrainedness,
          dof: cert.dof,
          entity_statuses: cert.entity_statuses,
          decomposition: cert.decomposition,
          witnesses: cert.witnesses,
        });
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "psketch_op",
    "Sketch operation MAINTAINED by minted constraints. op→params " +
      "(EntityRef={Line:uuid}):\n" +
      "trim {entity, cutter:EntityRef, pick:[x,y] on span to REMOVE};\n" +
      "extend {entity:EntityRef (line/arc), end:'start'|'end', boundary:EntityRef};\n" +
      "offset {entity on a closed loop, distance (+ enlarges)} (self-intersect refuses typed);\n" +
      "mirror {entities:[EntityRef], axis:uuid of a CONSTRUCTION line};\n" +
      "linear_pattern {entities, count (incl. source), dx, dy};\n" +
      "circular_pattern {entities, center:uuid|center_position:[x,y], count, angle_step (rad)};\n" +
      "curve_pattern {entities, rail:EntityRef (spline/arc), count, spacing? (arc-length; omit=even)};\n" +
      "phyllotaxis_pattern {entities, center…, count, spacing (c in r=c·√n)} (golden-angle Vogel spiral);\n" +
      "construction {entity:EntityRef, is_construction:bool};\n" +
      "exact tangent arcs, never hand-faceted: fillet|chamfer {corner:point-uuid, size}; " +
      "slot {c1,c2:[x,y], radius}; rounded_rectangle {center, width, height, radius, angle?}.\n" +
      "Returns the typed outcome + a fresh certificate digest; refusals typed (details.kind).",
    {
      csketch_id: z.string().uuid().describe("csketch id (psketch_begin)"),
      op: z
        .enum([
          "trim",
          "extend",
          "offset",
          "mirror",
          "linear_pattern",
          "circular_pattern",
          "curve_pattern",
          "phyllotaxis_pattern",
          "construction",
          "fillet",
          "chamfer",
          "slot",
          "rounded_rectangle",
        ])
        .describe("operation; see description for each op's params"),
      params: z
        .record(z.unknown())
        .describe("op params (see description); lengths mm, angles radians"),
    },
    async ({ csketch_id, op, params }) => {
      try {
        const route: Record<string, ["POST" | "PATCH", string]> = {
          trim: ["POST", "trim"],
          extend: ["POST", "extend"],
          offset: ["POST", "offset"],
          mirror: ["POST", "mirror"],
          linear_pattern: ["POST", "pattern/linear"],
          circular_pattern: ["POST", "pattern/circular"],
          curve_pattern: ["POST", "pattern/curve"],
          phyllotaxis_pattern: ["POST", "pattern/phyllotaxis"],
          construction: ["PATCH", "construction"],
          fillet: ["POST", "fillet"],
          chamfer: ["POST", "chamfer"],
          slot: ["POST", "slot"],
          rounded_rectangle: ["POST", "rounded-rectangle"],
        };
        const [method, path] = route[op];
        const r = await api(method, `/api/csketch/${csketch_id}/${path}`, params);
        return ok(r);
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "psketch_edit",
    "Change or remove what a parametric sketch already has. list: its constraints " +
      "with their ids and values; set_value: a new number for one dimension, solved " +
      "at once, and put back with the reason if the sketch cannot take it; " +
      "remove_constraint; delete: entities, with what only they used and every " +
      "constraint on them.",
    {
      csketch_id: z.string().uuid().describe("csketch id (psketch_begin)"),
      action: z.enum(["list", "set_value", "remove_constraint", "delete"]),
      constraint_id: z
        .string()
        .uuid()
        .optional()
        .describe("for set_value and remove_constraint (from psketch_constrain or list)"),
      value: z.number().optional().describe("for set_value: mm, or radians for an angle"),
      entities: z
        .array(z.record(z.string()))
        .optional()
        .describe("for delete: entity refs, e.g. [{Line:uuid}]"),
    },
    async ({ csketch_id, action, constraint_id, value, entities }) => {
      const base = `/api/csketch/${csketch_id}`;
      const missing = (field: string) =>
        typedErrorResult({
          refused: true,
          error_code: "missing_field",
          reason: `psketch_edit ${action} needs ${field}.`,
          retryable: false,
        });
      try {
        if (action === "list") {
          return ok({ constraints: await api("GET", `${base}/constraints`) });
        }
        if (action === "delete") {
          if (!entities || entities.length === 0) return missing("entities");
          return ok(await api("POST", `${base}/delete`, { entities }));
        }
        if (constraint_id === undefined) return missing("constraint_id");
        if (action === "remove_constraint") {
          await api("DELETE", `${base}/constraint/${constraint_id}`);
          return ok({ removed: constraint_id });
        }
        if (value === undefined) return missing("value");
        return ok(await api("PATCH", `${base}/constraint/${constraint_id}/value`, { value }));
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "psketch_plane_from_face",
    "Derive a CUSTOM sketch plane from a planar face of an existing part " +
      "(sketch-on-face). Returns {origin,u_axis,v_axis}: pass as `plane` to " +
      "psketch_extrude/psketch_revolve to put the profile on that face; " +
      "its normal points OUT of the part (+distance grows a boss; cut inward " +
      "via boolean). Part by part_id OR object_uuid. Refuses typed if the " +
      "face is not planar or not on the part.",
    {
      part_id: z.number().int().optional().describe("integer part_id; or object_uuid"),
      object_uuid: z.string().uuid().optional().describe("part object uuid; or part_id"),
      face_id: z
        .number()
        .int()
        .nonnegative()
        .describe("kernel face id on that part (inspect/perception tools list them)"),
    },
    async ({ part_id, object_uuid, face_id }) => {
      try {
        const ref = await resolvePartRef("psketch_plane_from_face", "object_uuid", part_id, object_uuid);
        if (!ref.ok) return typedErrorResult(ref.payload);
        const plane = await api("POST", "/api/sketch/plane-from-face", {
          object_id: ref.object_uuid,
          face_id,
        });
        return ok({ plane });
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "psketch_extrude",
    "Extrude the parametric sketch's closed regions into a solid. Hole-aware " +
      "(circles inside an outline become bores). `plane` places the profile in " +
      "the world (default XY; custom frames must be orthonormal — refused typed " +
      "otherwise); `direction` (default plane normal) may be oblique but an " +
      "in-plane direction refuses typed (zero-thickness sweep). On topology " +
      "errors the response names every gap/dangling endpoint for surgical repair.",
    {
      csketch_id: z.string().uuid().describe("csketch id (psketch_begin)"),
      distance: z.number().describe("extrusion length (mm); sign sets direction"),
      plane: planeSchema.optional(),
      direction: z
        .array(z.number())
        .length(3)
        .optional()
        .describe("world-space extrude direction; default = plane normal; oblique allowed"),
      name: z.string().optional().describe("display name"),
    },
    async ({ csketch_id, distance, plane, direction, name }) => {
      try {
        const r = await api("POST", `/api/csketch/${csketch_id}/extrude`, {
          distance,
          plane: plane ?? undefined,
          direction: direction ?? undefined,
          name: name ?? null,
        });
        const part_id = await newestPartId();
        return await okp(
          {
            object_uuid: r.object?.id ?? null, // pass to `boolean` as an operand
            part_id, // kernel id for render/verify/inspect tools
            solid_id: r.solid_id,
            ...stepOf(r),
            triangles: r.stats?.triangle_count,
            regions: r.stats?.regions,
          },
          part_id,
        );
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "psketch_revolve",
    "Revolve the parametric sketch's closed regions about an IN-PLANE axis. " +
      "Typed-analytic where honest: lines → exact cylinder/cone bands + planar " +
      "annuli, arcs/splines → exact revolved surfaces; full circles fall back to " +
      "sampling (stats.sampled_loops). Profiles must not cross the axis. " +
      "`plane` places the profile in the world (default XY; custom frames must " +
      "be orthonormal — refused typed otherwise).",
    {
      csketch_id: z.string().uuid().describe("csketch id (psketch_begin)"),
      plane: planeSchema.optional(),
      axis_origin: z
        .array(z.number()).length(2)
        .describe("point on the axis, sketch-plane coords [x,y] mm"),
      axis_direction: z
        .array(z.number()).length(2)
        .describe("axis direction in sketch-plane coords [x,y]"),
      angle_deg: z.number().optional().describe("degrees, default 360"),
      angle: z.number().optional().describe("radians, deprecated"),
      segments: z
        .number()
        .int()
        .min(3)
        .max(512)
        .optional()
        .describe("angular tessellation count for sampled loops"),
      name: z.string().optional().describe("display name"),
    },
    async ({ csketch_id, plane, axis_origin, axis_direction, angle_deg, angle, segments, name }) => {
      // ONE angle unit for both revolve tools: DEGREES (`revolve.angle_deg`,
      // `transform.rotation.angle_deg`). `angle` (radians) is the pre-2026-11-18
      // name, still accepted so an existing caller keeps working; naming both
      // is refused rather than guessing which one was meant.
      if (angle_deg !== undefined && angle !== undefined) {
        return typedErrorResult({
          refused: true,
          error_code: "invalid_parameter",
          reason: "psketch_revolve: give angle_deg (degrees) OR the deprecated angle (radians), not both",
          retryable: false,
        });
      }
      const radians = angle_deg !== undefined ? (angle_deg * Math.PI) / 180 : angle;
      try {
        const r = await api("POST", `/api/csketch/${csketch_id}/revolve`, {
          plane: plane ?? undefined,
          axis_origin,
          axis_direction,
          // The route's own unit is radians (csketch.rs revolve request).
          angle: radians ?? undefined,
          segments: segments ?? undefined,
          name: name ?? null,
        });
        const part_id = await newestPartId();
        return await okp(
          {
            object_uuid: r.object?.id ?? null,
            part_id,
            solid_id: r.solid_id,
            ...stepOf(r),
            triangles: r.stats?.triangle_count,
            regions: r.stats?.regions,
            analytic_loops: r.stats?.analytic_loops,
            sampled_loops: r.stats?.sampled_loops,
          },
          part_id,
        );
      } catch (e) {
        return fail(e);
      }
    },
  );
}
