/**
 * The agent's dimensioning tools (drawing tools slice 2, vault spec
 * 2026-12-03 section C): the agent decides WHAT to dimension and WHERE; the
 * kernel measures every number from the B-Rep. No tool here takes a value
 * for a measured dimension.
 *
 *   drawing_add_dimension          POST   /api/drawings/{id}/added-dimensions   (dimension or callout)
 *   drawing_add_dimension_group    POST   /api/drawings/{id}/added-dimensions   (group)
 *   drawing_reattach_dimension     PATCH  /api/drawings/{id}/added-dimensions/{dim}
 *   drawing_delete_added_dimension DELETE /api/drawings/{id}/added-dimensions/{dim}
 *   drawing_restore_dimension      POST   /api/drawings/{id}/dimensions/{dim}/restore
 *   drawing_suppressed_dimensions  GET    /api/drawings/{id}/suppressed-dimensions
 *   drawing_restyle_dimensions     POST   /api/drawings/{id}/restyle
 *   drawing_count_dimensions       POST   /api/drawings/{id}/count
 *   drawing_notes                  POST   /api/drawings/{id}/notes
 *
 * Every change is decided by the drawing policy (Cedar) and the sheet
 * certificate, recorded as one undoable timeline event, and answers the
 * route's delta and warning through deltaReport (drawing_delta.ts). A
 * refusal names the policy or the kernel's reason and the tool to use
 * instead.
 */

import type { ToolHost } from "../registry.js";
import { z } from "zod";
import { api, ok, fail } from "../core.js";
import { deltaReport } from "../drawing_delta.js";

const drawingIdArg = z.string().uuid().describe("drawing_id from make_drawing");
const viewArg = z.string().min(1).describe("the view to draw it in: its name (FRONT, TOP, ...) or id");

/** A feature of the part, by its LIVE face / edge / vertex ids. */
const featureArg = z
  .object({
    type: z
      .enum(["plane", "axis", "tangent", "edge", "vertex", "rim"])
      .describe(
        "plane: a planar face; axis: the axis of a cylinder/cone/torus face (a sphere's centre); " +
          "tangent: a cylinder's tangent line (with side); edge: a straight or circular edge " +
          "(edge id, or its two faces); vertex: a corner (vertex id, or the faces meeting there); " +
          "rim: the circle where two coaxial turned faces meet (faces)",
      ),
    face: z.number().int().nonnegative().optional().describe("the face id (plane, axis, tangent)"),
    side: z
      .enum(["min", "max"])
      .optional()
      .describe("tangent: the line at the smaller / larger coordinate along the measured direction"),
    edge: z.number().int().nonnegative().optional().describe("edge: its id"),
    vertex: z.number().int().nonnegative().optional().describe("vertex: its id"),
    faces: z
      .array(z.number().int().nonnegative())
      .optional()
      .describe("edge/rim: its two faces; vertex: the faces meeting at it"),
  })
  .describe("a feature of the part, named by face/edge/vertex ids (drawing_dimensions, get_part)");

const alongArg = z
  .enum(["x", "y", "z", "horizontal", "vertical", "aligned"])
  .describe(
    "the direction measured: a model axis, the model axis this view draws horizontally / " +
      "vertically, or aligned (a plane's normal, the line between two points, the perpendicular " +
      "between parallel axes)",
  );

/** One dimension of the answer, as the agent reads it. */
function dimensionRow(d: any) {
  return {
    id: d?.id,
    view: d?.view ?? null,
    kind: d?.kind ?? null,
    value: typeof d?.value === "number" ? +d.value.toFixed(6) : null,
    unit: d?.unit ?? null,
    ink: d?.ink ?? d?.label ?? null,
    faces: d?.faces ?? [],
    added: d?.added ?? null,
  };
}

/** A sheet change's answer: the warning first, what was done, the dimensions, the delta. */
export function changeAnswer(drawing_id: string, r: any) {
  const { warning, delta } = deltaReport(r);
  return ok({
    warning,
    drawing_id,
    done: r?.done ?? null,
    dimensions: Array.isArray(r?.dimensions) ? r.dimensions.map(dimensionRow) : [],
    certificate: r?.feedback
      ? {
          before: r.feedback.certificate_before ?? null,
          after: r.feedback.certificate_after ?? null,
          note: r.feedback.note ?? null,
        }
      : null,
    stations: r?.certificate?.station_completeness ?? null,
    ...(Array.isArray(r?.notes) ? { notes: r.notes } : {}),
    policy: r?.policy ? { decision: r.policy.decision, policies: r.policy.policies ?? [] } : null,
    delta,
  });
}

/** Drop the keys an agent left out, so the kernel reads only what was named. */
function defined(o: Record<string, unknown>): Record<string, unknown> {
  return Object.fromEntries(Object.entries(o).filter(([, v]) => v !== undefined));
}

export function registerDrawingDimensionTools(server: ToolHost): void {
  // ── drawing_add_dimension ──────────────────────────────────────────────
  server.tool(
    "drawing_add_dimension",
    "ADD A DIMENSION the kernel measures: you name WHAT and WHERE, never the value. " +
      "kind=linear between two features (from, to: a plane, a feature axis, a cylinder's " +
      "tangent, an edge, a vertex or a rim) along x/y/z, the view's horizontal/vertical, or " +
      "aligned; kind=diameter or radius on a face; kind=angle between two planes (seen edge-on) " +
      "or two straight edges -- faces that meet make the wedge at their edge, edges that meet " +
      "the corner's angle; otherwise name opening=acute or obtuse; kind=cone_angle on a cone " +
      "face; kind=arc_length along an arc edge (name the edge by its id where two faces meet " +
      "in more than one); " +
      "kind=callout: a callout the kernel recognises, named by a face of its feature (callout=" +
      "hole: the stack, drill, depth or THRU, counterbore / countersink; pattern: '4× Ø6.6 THRU'; " +
      "pcd: a bolt circle's pitch circle; chamfer: '1 × 45°'; thread is refused, none is " +
      "recognised). Refused typed when the features define no such measurement (planes not " +
      "square to the direction, a face that is no cylinder, a direction this view " +
      "foreshortens, a face in no recognised feature). Recorded by the faces' persistent ids, " +
      "re-measured on every rebuild, certified like every dimension. Answers the delta.",
    {
      drawing_id: drawingIdArg,
      view: viewArg,
      kind: z
        .enum(["linear", "diameter", "radius", "angle", "cone_angle", "arc_length", "callout"])
        .describe("what is measured"),
      from: featureArg.optional().describe("linear / angle: the first feature"),
      to: featureArg.optional().describe("linear / angle: the second feature"),
      along: alongArg.optional(),
      face: z
        .number()
        .int()
        .nonnegative()
        .optional()
        .describe("diameter / radius / cone_angle / callout: the face id"),
      edge: featureArg.optional().describe("arc_length: the arc ({type: edge, edge} or {type: edge, faces})"),
      callout: z
        .enum(["hole", "pattern", "pcd", "chamfer", "thread"])
        .optional()
        .describe("kind=callout: which recognised callout"),
      opening: z
        .enum(["acute", "obtuse"])
        .optional()
        .describe(
          "kind=angle: which of the two angles, where the features do not meet at an edge or a corner",
        ),
    },
    async (a) => {
      try {
        const dimension = defined({
          kind: a.kind,
          from: a.from,
          to: a.to,
          along: a.along,
          face: a.face,
          edge: a.edge,
          callout: a.callout,
          opening: a.opening,
        });
        const r = await api(
          "POST",
          `/api/drawings/${a.drawing_id}/added-dimensions`,
          { view: a.view, dimension },
          180_000,
        );
        return changeAnswer(a.drawing_id, r);
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_add_dimension_group ────────────────────────────────────────
  server.tool(
    "drawing_add_dimension_group",
    "ADD A GROUP OF LOCATIONS from one datum feature through several features, along one " +
      "direction, in one view, each measured by the kernel: style=baseline (every feature from " +
      "the datum), chain (each from the one before, nearest the datum first; refused when the " +
      "features stand on both sides of the datum) or ordinate (values written in a band from a " +
      "0 at the datum). Restyle it later with drawing_restyle_dimensions. Answers the delta.",
    {
      drawing_id: drawingIdArg,
      view: viewArg,
      datum: featureArg.describe("the datum feature every location is measured from"),
      features: z.array(featureArg).min(1).describe("the features located from it"),
      along: alongArg,
      style: z.enum(["baseline", "chain", "ordinate"]).describe("how the group is stated"),
    },
    async (a) => {
      try {
        const r = await api(
          "POST",
          `/api/drawings/${a.drawing_id}/added-dimensions`,
          {
            view: a.view,
            group: { datum: a.datum, features: a.features, along: a.along, style: a.style },
          },
          180_000,
        );
        return changeAnswer(a.drawing_id, r);
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_reattach_dimension ─────────────────────────────────────────
  server.tool(
    "drawing_reattach_dimension",
    "POINT A DIMENSION YOU ADDED AT OTHER FEATURES of the same kind, re-measured by the " +
      "kernel: a linear's from / to / along, an angle's from / to, a diameter's / radius's / cone " +
      "angle's / callout's face, an arc length's edge. Its id stays, so its tolerance and text " +
      "stay. An automatic dimension is refused (it is the model's): take it off with " +
      "drawing_remove_dimension and add the one you want. Answers the delta.",
    {
      drawing_id: drawingIdArg,
      dimension_id: z.string().min(1).describe("the added dimension's id (it starts with 'a')"),
      from: featureArg.optional().describe("linear / angle: the new first feature"),
      to: featureArg.optional().describe("linear / angle: the new second feature"),
      along: alongArg.optional(),
      face: z.number().int().nonnegative().optional().describe("the new face"),
      edge: featureArg.optional().describe("arc_length: the new arc edge"),
    },
    async (a) => {
      try {
        const body = defined({ from: a.from, to: a.to, along: a.along, face: a.face, edge: a.edge });
        const r = await api(
          "PATCH",
          `/api/drawings/${a.drawing_id}/added-dimensions/${encodeURIComponent(a.dimension_id)}`,
          body,
          180_000,
        );
        return changeAnswer(a.drawing_id, r);
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_delete_added_dimension ─────────────────────────────────────
  server.tool(
    "drawing_delete_added_dimension",
    "TAKE A DIMENSION YOU ADDED OFF FOR GOOD (also one whose face is gone: the certificate " +
      "reports it dangling until it is reattached or taken off). Refused when it alone stated " +
      "a value the model owes. An automatic dimension is refused: suppress it with " +
      "drawing_remove_dimension (a signed suppression). Answers the delta.",
    {
      drawing_id: drawingIdArg,
      dimension_id: z.string().min(1).describe("the added dimension's id (it starts with 'a')"),
    },
    async (a) => {
      try {
        const r = await api(
          "DELETE",
          `/api/drawings/${a.drawing_id}/added-dimensions/${encodeURIComponent(a.dimension_id)}`,
        );
        return changeAnswer(a.drawing_id, r);
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_restore_dimension ──────────────────────────────────────────
  server.tool(
    "drawing_restore_dimension",
    "BRING BACK A SUPPRESSED DIMENSION (the inverse of drawing_remove_dimension); what else " +
      "was authored on it stays. drawing_suppressed_dimensions lists what can be restored. " +
      "Refused by the drafting standard when the sheet states it elsewhere now. Answers the " +
      "delta.",
    {
      drawing_id: drawingIdArg,
      dimension_id: z.string().min(1).describe("its id (or key) from drawing_suppressed_dimensions"),
    },
    async (a) => {
      try {
        const r = await api(
          "POST",
          `/api/drawings/${a.drawing_id}/dimensions/${encodeURIComponent(a.dimension_id)}/restore`,
        );
        return changeAnswer(a.drawing_id, r);
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_suppressed_dimensions ──────────────────────────────────────
  server.tool(
    "drawing_suppressed_dimensions",
    "LIST EVERY SUPPRESSED DIMENSION of a sheet: its id and key, view, kind, label, who took " +
      "it off and why -- what drawing_restore_dimension can bring back.",
    { drawing_id: drawingIdArg },
    async ({ drawing_id }) => {
      try {
        const r = await api("GET", `/api/drawings/${drawing_id}/suppressed-dimensions`);
        return ok(r);
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_restyle_dimensions ─────────────────────────────────────────
  server.tool(
    "drawing_restyle_dimensions",
    "RESTYLE LOCATIONS AS BASELINE, CHAIN OR ORDINATE: name the dimensions, or a view and " +
      "the axis (x, y, z) to take all its locations along it. A group you added is restated " +
      "(each re-measured); the automatic sheet's locations from one datum keep what they " +
      "measure (a chain restates each from the one before; the certificate re-measures both " +
      "ends). Refused typed when they are not from one datum along one axis. Answers the delta.",
    {
      drawing_id: drawingIdArg,
      style: z.enum(["baseline", "chain", "ordinate"]).describe("the style to state them in"),
      dimensions: z.array(z.string()).optional().describe("the dimension ids to restyle"),
      view: z.string().optional().describe("or: every location of this view along `along`"),
      along: z.enum(["x", "y", "z"]).optional().describe("with view: the axis the locations run along"),
    },
    async (a) => {
      try {
        const body = defined({
          style: a.style,
          dimensions: a.dimensions,
          view: a.view,
          along: a.along,
        });
        const r = await api("POST", `/api/drawings/${a.drawing_id}/restyle`, body, 180_000);
        return changeAnswer(a.drawing_id, r);
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_notes ──────────────────────────────────────────────────────
  server.tool(
    "drawing_notes",
    "WRITE THE SHEET'S NOTES: the numbered lines under the units and tolerance (break edges, " +
      "finish, heat treatment, process). Send every note in order; the list replaces the one " +
      "on the sheet, so a note is added, edited, moved or removed by sending the list again. " +
      "Write only what you were told or the user agreed: nothing checks a note against the " +
      "part. Units and the general tolerance are refused here (drawing_set_title states the " +
      "tolerance). Answers the notes and the delta.",
    {
      drawing_id: drawingIdArg,
      notes: z.array(z.string().min(1)).describe("every note, in order; [] takes them all off"),
    },
    async (a) => {
      try {
        const r = await api("POST", `/api/drawings/${a.drawing_id}/notes`, { notes: a.notes }, 180_000);
        return changeAnswer(a.drawing_id, r);
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_count_dimensions ───────────────────────────────────────────
  server.tool(
    "drawing_count_dimensions",
    "COUNT OR UNCOUNT EQUAL FEATURES: mode=count states equal radii / diameters / angles / " +
      "blends of one view once with their count ('3× R5', the first named heads it; the " +
      "certificate re-measures every one); mode=uncount states a counted callout's features one " +
      "by one again. Lengths are never counted (two equal lengths are two places). Answers " +
      "the delta.",
    {
      drawing_id: drawingIdArg,
      dimension_ids: z.array(z.string()).min(1).describe("count: the equal dimensions (two or more); uncount: the counted callout(s)"),
      mode: z.enum(["count", "uncount"]).describe("count or uncount"),
    },
    async (a) => {
      try {
        const r = await api(
          "POST",
          `/api/drawings/${a.drawing_id}/count`,
          { dimensions: a.dimension_ids, mode: a.mode },
          180_000,
        );
        return changeAnswer(a.drawing_id, r);
      } catch (e) {
        return fail(e);
      }
    },
  );
}
