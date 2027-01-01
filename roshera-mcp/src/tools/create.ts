/** Creation tools — sketches, composite primitives, revolve, loft. */

import type { ToolHost } from "../registry.js";
import { z } from "zod";
import {
  api,
  ok,
  fail,
  okp,
  stepOf,
  placement,
  newestPartId,
  PlaneSchema,
  resolvePlane,
  cross3,
  UUID_NOTE,
  resolvePartRef,
} from "../core.js";
import { typedErrorResult } from "../gates.js";

export function registerCreateTools(server: ToolHost) {
  server.tool(
    "create_sketch",
    "Start a click-draft sketch session on a plane; returns sketch_id for " +
      "sketch_points/sketch_add_shape/sketch_extrude. Prefer create_box / " +
      "create_cylinder when they fit (fewer round trips); prefer psketch_* for " +
      "constraint-exact geometry. NOT for many-vertex profiles: this surface " +
      "has no bulk point route (sketch_points costs one backend mutation per " +
      "point). Any loop over ~10 vertices belongs in psketch_begin + " +
      "psketch_add_entity {kind:'polyline'} + psketch_extrude, which sends the " +
      "whole profile in one call.",
    {
      plane: PlaneSchema,
      tool: z
        .enum(["rectangle", "circle", "polyline"])
        .describe("first shape's kind"),
    },
    async ({ plane, tool }) => {
      try {
        const s = await api("POST", "/api/sketch", { plane, tool });
        return ok({ sketch_id: s.id, shapes: s.shapes?.length ?? 1 });
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "sketch_add_shape",
    "Add another shape to an existing sketch (e.g. hole circles inside an outer " +
      "boundary — outer/hole roles are assigned at extrude time). Returns the " +
      "new shape_index.",
    {
      sketch_id: z.string().describe("sketch_id from create_sketch"),
      tool: z
        .enum(["rectangle", "circle", "polyline"])
        .describe("shape kind to add"),
    },
    async ({ sketch_id, tool }) => {
      try {
        const s = await api("POST", `/api/sketch/${sketch_id}/shape`, { tool });
        return ok({ shape_index: (s.shapes?.length ?? 1) - 1 });
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "sketch_points",
    "Add plane-local points to a click-draft shape. ONE MCP call, but the " +
      "click-draft REST surface has no bulk point route, so this issues ONE " +
      "BACKEND MUTATION PER POINT — 256 points = 256 mutations, which exhausts " +
      "the per-identity rate budget. Use it only for the 2–8 points of a " +
      "rectangle, circle or short outline. For PROFILE geometry (gear teeth, " +
      "cams, airfoils, any loop over ~10 vertices) do NOT use this tool: use " +
      "psketch_begin + psketch_add_entity {kind:'polyline', params:{points:[…], " +
      "closed:true}}, which sends EVERY vertex in a SINGLE backend call, then " +
      "psketch_extrude. Never place profile points one at a time.",
    {
      sketch_id: z.string().describe("sketch_id from create_sketch"),
      points: z
        .array(z.array(z.number()).length(2))
        .min(1)
        .describe(
          "plane-local [u,v] points (mm). rectangle: 2 opposite corners; " +
            "circle: center then a rim point; polyline: every vertex of the closed polygon",
        ),
      shape_index: z
        .number()
        .int()
        .optional()
        .describe("target shape (from sketch_add_shape); omit = first shape"),
    },
    async ({ sketch_id, points, shape_index }) => {
      try {
        const base =
          shape_index === undefined
            ? `/api/sketch/${sketch_id}/point`
            : `/api/sketch/${sketch_id}/shape/${shape_index}/point`;
        for (const p of points) {
          await api("POST", base, { point: p });
        }
        return ok({ added: points.length });
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "sketch_extrude",
    "Extrude the sketch into a solid along the plane normal. Multi-shape " +
      "sketches get region detection (outer boundary + holes). Returns the new " +
      "part id + placement.",
    {
      sketch_id: z.string().describe("sketch_id from create_sketch"),
      distance: z
        .number()
        .describe("extrusion length (mm) along the plane normal; sign sets direction"),
      name: z.string().optional().describe("display name"),
    },
    async ({ sketch_id, distance, name }) => {
      try {
        const r = await api("POST", `/api/sketch/${sketch_id}/extrude`, {
          distance,
          name: name ?? null,
        });
        const id = await newestPartId();
        return await okp({ part_id: id, ...stepOf(r), placement: id !== null ? await placement(id) : null }, id);
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "plane_from_face",
    "Derive a sketch plane FROM an existing planar face ('sketch on this face'). " +
      "Returns {origin, u_axis, v_axis} to pass as a `plane` to create_*/create_sketch. " +
      "Name the part by part_id OR object_id (its object_uuid).",
    {
      part_id: z
        .number()
        .int()
        .optional()
        .describe("integer part_id (list_parts); or give object_id (the object_uuid)"),
      object_id: z
        .string()
        .uuid()
        .optional()
        .describe(`the part's object_uuid; ${UUID_NOTE}; or give part_id`),
      face_id: z
        .number()
        .int()
        .describe("planar face id from get_pointer or a render 'ids' legend"),
    },
    async ({ part_id, object_id, face_id }) => {
      try {
        const ref = await resolvePartRef("plane_from_face", "object_id", part_id, object_id);
        if (!ref.ok) return typedErrorResult(ref.payload);
        return ok(
          await api("POST", "/api/sketch/plane-from-face", { object_id: ref.object_uuid, face_id }),
        );
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.registerTool(
    "create_box",
    {
      description:
        "ONE-CALL analytic box: `width`×`depth` on the plane, extruded `height` " +
        "along +normal. The box BASE sits at the base-centre; it is NOT centred " +
        "on the base point. Returns object_uuid (what boolean/transform take) + " +
        "part_id + placement.",
      inputSchema: z
        .object({
          plane: PlaneSchema.default("xy").describe("orientation: width→u, depth→v, height→u×v"),
          cx: z.number().default(0).describe("base-centre u offset (mm)"),
          cy: z.number().default(0).describe("base-centre v offset (mm)"),
          center: z
            .array(z.number()).length(3)
            .optional()
            .describe("explicit world base-centre [x,y,z] mm; overrides plane+cx+cy"),
          width: z.number().positive().describe("size along u (mm)"),
          depth: z.number().positive().describe("size along v (mm)"),
          height: z.number().describe("extrusion along normal (mm)"),
          name: z.string().optional().describe("display name"),
        })
        .strict(),
    },
    async ({ plane, cx, cy, center, width, depth, height, name }) => {
      try {
        // Base centre: explicit `center` wins; otherwise plane origin + cx·u + cy·v.
        // Orientation (u/v axes and the height direction u×v) always follows the plane.
        const p = resolvePlane(plane);
        const base =
          center ?? [0, 1, 2].map((i) => p.o[i] + cx * p.u[i] + cy * p.v[i]);
        const r = await api("POST", "/api/geometry/box", {
          center: base,
          u_axis: p.u,
          v_axis: p.v,
          width,
          depth,
          height,
          name: name ?? null,
        });
        const id = await newestPartId();
        return await okp(
          {
            object_uuid: r.object?.id ?? null, // operand for boolean / transform
            part_id: id,
            ...stepOf(r),
            placement: id !== null ? await placement(id) : null,
          },
          id,
        );
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.registerTool(
    "create_cylinder",
    {
      description:
        "ONE-CALL analytic cylinder with one smooth lateral face. Its BASE-face " +
        "centre sits at `center` (or cx,cy on the plane); it extrudes `height` " +
        "along +`axis`, NOT centred on the base point. Returns object_uuid " +
        "(what boolean/transform take) + part_id + placement.",
      inputSchema: z
        .object({
          plane: PlaneSchema.default("xy").describe("orientation when center/axis omitted"),
          cx: z.number().default(0).describe("base-centre u offset (mm)"),
          cy: z.number().default(0).describe("base-centre v offset (mm)"),
          center: z
            .array(z.number()).length(3)
            .optional()
            .describe("explicit world base-centre [x,y,z] mm; overrides plane+cx+cy"),
          axis: z
            .array(z.number()).length(3)
            .optional()
            .describe("extrusion direction [x,y,z]; default = plane normal"),
          radius: z.number().positive().describe("radius (mm)"),
          height: z.number().describe("extrusion length along +axis (mm)"),
          name: z.string().optional().describe("display name"),
        })
        .strict(),
    },
    async ({ plane, cx, cy, center, axis, radius, height, name }) => {
      try {
        // Base centre: explicit `center` wins; otherwise plane origin + cx·u + cy·v.
        // Axis: explicit `axis` wins; otherwise u × v (the plane normal).
        const p = resolvePlane(plane);
        const base =
          center ?? [0, 1, 2].map((i) => p.o[i] + cx * p.u[i] + cy * p.v[i]);
        const dir = axis ?? cross3(p.u, p.v);
        const r = await api("POST", "/api/geometry/cylinder", {
          center: base,
          axis: dir,
          radius,
          height,
          name: name ?? null,
        });
        const id = await newestPartId();
        return await okp(
          {
            object_uuid: r.object?.id ?? null, // operand for boolean / transform
            part_id: id,
            ...stepOf(r),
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
    "create_cone",
    "ONE-CALL analytic cone or frustum with a true smooth cone surface. " +
      "`base_radius` sits at `center`; `top_radius` (0 = sharp apex) at " +
      "center+axis·height. Returns part id + placement.",
    {
      center: z
        .array(z.number()).length(3)
        .default([0, 0, 0])
        .describe("world base-face centre [x,y,z] mm"),
      axis: z
        .array(z.number()).length(3)
        .default([0, 0, 1])
        .describe("apex direction [x,y,z]"),
      base_radius: z.number().nonnegative().describe("base radius (mm)"),
      top_radius: z.number().nonnegative().default(0).describe("top radius (mm); 0 = apex"),
      height: z.number().positive().describe("base-to-top along axis (mm)"),
      name: z.string().optional().describe("display name"),
    },
    async ({ center, axis, base_radius, top_radius, height, name }) => {
      try {
        const r = await api("POST", "/api/geometry/cone", {
          center,
          axis,
          base_radius,
          top_radius,
          height,
          name: name ?? null,
        });
        const id = r.solid_id ?? (await newestPartId());
        return await okp(
          {
            object_uuid: r.object?.id ?? null, // operand for boolean / transform
            part_id: id,
            ...stepOf(r),
            placement: id !== null ? await placement(id) : null,
          },
          id,
        );
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.registerTool(
    "create_sphere",
    {
      description:
        "ONE-CALL analytic sphere of `radius` at `center`. Returns object_uuid " +
        "(what boolean/transform take) + part_id + placement.",
      inputSchema: z
        .object({
          radius: z.number().positive().describe("sphere radius (mm)"),
          center: z
            .array(z.number()).length(3)
            .optional()
            .describe("world centre [x,y,z] mm; defaults to the origin"),
          name: z.string().optional().describe("display name"),
        })
        .strict(),
    },
    async ({ radius, center, name }) => {
      try {
        const r = await api("POST", "/api/geometry", {
          shape_type: "sphere",
          parameters: { radius },
          // Top-level `position` → the kernel builds the sphere there
          // (world-absolute), matching create_cylinder/create_cone.
          position: center ?? [0, 0, 0],
        });
        const uuid: string | null = r.object?.id ?? null;
        // `POST /api/geometry` takes no name (it names the part "Sphere <id>"),
        // unlike the box/cylinder/cone routes. The name is applied through the
        // part-name route. The sphere exists either way, so a name the server
        // does not take is reported on the result, never dropped in silence
        // and never turned into a failed create.
        let naming: { name: string } | { name_not_applied: string } | null = null;
        if (name !== undefined) {
          if (uuid === null) {
            naming = { name_not_applied: "the create answer named no object uuid to rename" };
          } else {
            try {
              const renamed = await api(
                "POST",
                `/api/parts/uuid/${encodeURIComponent(uuid)}/name`,
                { name },
              );
              naming = { name: typeof renamed?.name === "string" ? renamed.name : name };
            } catch (e) {
              naming = { name_not_applied: e instanceof Error ? e.message : String(e) };
            }
          }
        }
        const id = await newestPartId();
        return await okp(
          {
            object_uuid: uuid, // operand for boolean / transform
            part_id: id,
            ...stepOf(r),
            ...(naming ?? {}),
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
    "revolve",
    "Solid of revolution from a closed [r,z] meridian (mm; r=distance from " +
      "axis, must be ≥0 and never cross it; z=along axis) — axisymmetric parts " +
      "watertight in one op. Give ONE of `profile` (sampled polyline) or " +
      "`profile_segments` (typed line/arc/nurbs, each revolved to an EXACT " +
      "surface — for nozzles/vessels). Hollow = trace the wall section. " +
      "`pitch`+`turns` sweep a thread's ridge. Returns a NEW part_id + object_uuid.",
    {
      profile: z
        .array(z.array(z.number()).length(2))
        .min(3)
        .optional()
        .describe("closed [r,z] polyline (mm); auto-closes"),
      profile_segments: z
        .array(
          z.discriminatedUnion("type", [
            z.object({
              type: z.literal("line"),
              start: z.array(z.number()).length(2).describe("[r,z] mm"),
              end: z.array(z.number()).length(2).describe("[r,z] mm"),
            }),
            z.object({
              type: z.literal("arc"),
              center: z.array(z.number()).length(2).describe("centre [r,z] mm"),
              radius: z.number().positive().describe("mm"),
              start_angle: z.number().describe("radians (+r→+z)"),
              end_angle: z.number().describe("radians (+r→+z)"),
              ccw: z.boolean().describe("sweep start→end sense"),
            }),
            z.object({
              type: z.literal("nurbs"),
              degree: z
                .number()
                .int()
                .min(1)
                .max(7)
                .describe("NURBS curve degree 1..7; needs ≥ degree+1 control_points"),
              control_points: z
                .array(z.array(z.number()).length(2))
                .min(2)
                .describe("[r,z] CPs mm"),
              weights: z.array(z.number()).optional().describe("one per CP; omit = non-rational"),
              knots: z.array(z.number()).describe("knot vector, length = CPs+degree+1"),
            }),
          ]),
        )
        .min(1)
        .optional()
        .describe(
          "typed [r,z] segments in loop order (auto-closes). Full-360° ONLY; " +
            "exclusive with the `profile` modes",
        ),
      axis_origin: z
        .array(z.number()).length(3)
        .default([0, 0, 0])
        .describe("point on the axis [x,y,z] mm"),
      axis_direction: z
        .array(z.number()).length(3)
        .default([0, 0, 1])
        .describe("axis direction [x,y,z]"),
      angle_deg: z.number().optional().describe("default 360"),
      segments: z.number().int().min(3).max(512).optional(),
      pitch: z.number().positive().optional().describe("mm a turn"),
      turns: z.number().positive().optional(),
      left_handed: z.boolean().optional(),
      smooth: z
        .boolean()
        .optional()
        .describe("fit a smooth NURBS wall to `profile` (needs bore_radius)"),
      bore_radius: z.number().optional().describe("hollow bore radius (mm) for smooth=true"),
      wall_thickness: z
        .number()
        .optional()
        .describe("`profile` = inner contour, outer offset by this (mm)"),
      name: z.string().optional().describe("display name"),
    },
    async ({
      profile,
      profile_segments,
      axis_origin,
      axis_direction,
      angle_deg,
      segments,
      pitch,
      turns,
      left_handed,
      smooth,
      bore_radius,
      wall_thickness,
      name,
    }) => {
      try {
        const r = await api("POST", "/api/geometry/revolve", {
          // The server refuses profile+profile_segments together; forward
          // only the mode the caller chose.
          ...(profile !== undefined ? { profile } : {}),
          ...(profile_segments !== undefined ? { profile_segments } : {}),
          axis_origin,
          axis_direction,
          // A thread takes none of what shapes a plain revolve: the server
          // refuses one sent with it, so only what the caller gave goes.
          ...(pitch !== undefined || turns !== undefined || left_handed !== undefined
            ? { pitch, turns, left_handed, angle_deg, segments, smooth, bore_radius, wall_thickness }
            : {
                angle_deg: angle_deg ?? 360,
                segments: segments ?? 96,
                smooth: smooth ?? false,
                bore_radius: bore_radius ?? 0,
                wall_thickness: wall_thickness ?? 0,
              }),
          name: name ?? null,
        });
        const id = r.solid_id ?? (await newestPartId());
        return await okp(
          {
            object_uuid: r.object?.id ?? null, // operand for boolean / transform
            part_id: id,
            ...stepOf(r),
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
    "nurbs_loft",
    "Watertight FREEFORM SOLID: skin one NURBS surface through a stack of " +
      "cross-section rings — for organic shapes revolve/extrude can't make " +
      "(bulged barrels, ogives, lobed transitions). First and last rings become " +
      "planar caps.",
    {
      sections: z
        .array(z.array(z.array(z.number()).length(3)).min(3))
        .min(2)
        .describe(
          "ordered stack of OPEN cross-section rings of [x,y,z] points (mm), " +
            "SAME count each (auto-closed); first/last must be planar (caps)",
        ),
      degree_u: z
        .number()
        .int()
        .min(1)
        .max(7)
        .default(3)
        .describe("NURBS degree around each section"),
      degree_v: z
        .number()
        .int()
        .min(1)
        .max(7)
        .default(3)
        .describe("NURBS degree along the loft (3 = G2 continuity)"),
      name: z.string().optional().describe("display name"),
    },
    async ({ sections, degree_u, degree_v, name }) => {
      try {
        const r = await api("POST", "/api/geometry/nurbs_loft", {
          sections,
          degree_u,
          degree_v,
          name: name ?? null,
        });
        const id = r.solid_id ?? (await newestPartId());
        return await okp(
          {
            object_uuid: r.object?.id ?? null, // operand for boolean / transform
            part_id: id,
            ...stepOf(r),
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
    "height_field",
    "Block whose top is a smooth spline surface over a grid of control " +
      "heights: crowned pads, dished plates, terrain. Flat base and sides.",
    {
      size: z.array(z.number()).length(2).describe("[x, y] size of the base (mm)"),
      heights: z
        .array(z.array(z.number()).min(2))
        .min(2)
        .describe("control heights (mm), heights[i][j] with i along x, j along y"),
      knots_u: z
        .array(z.number())
        .optional()
        .describe("clamped knots along x; even cubic if omitted"),
      knots_v: z
        .array(z.number())
        .optional()
        .describe("clamped knots along y; even cubic if omitted"),
      origin: z
        .array(z.number())
        .length(3)
        .optional()
        .describe("base corner under heights[0][0] [x,y,z] (mm)"),
      x_axis: z.array(z.number()).length(3).optional().describe("way the first size runs"),
      y_axis: z
        .array(z.number())
        .length(3)
        .optional()
        .describe("way the second size runs, square to x_axis"),
      name: z.string().optional().describe("display name"),
    },
    async (args) => {
      try {
        const r = await api("POST", "/api/geometry/height_field", args);
        const id = r.solid_id ?? (await newestPartId());
        return await okp(
          {
            object_uuid: r.object?.id ?? null, // operand for boolean / transform
            part_id: id,
            ...stepOf(r),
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

  const outer = z
    .array(z.any())
    .min(1)
    .describe(
      "outer loop: corners [x,y], or edges in walk order {kind:'line',start,end} | " +
        "{kind:'arc',center,radius,start_angle,end_angle,ccw} (radians) | " +
        "{kind:'circle',center,radius} | {kind:'nurbs',degree,control_points,weights,knots}",
    );
  const holes = z.array(z.array(z.any())).optional().describe("hole loops, each as outer");

  server.tool(
    "scaled_loft",
    "Outline joined by straight lines to its scaled copy: " +
      "drafted bosses, funnels, stumps. Exact walls.",
    {
      outer,
      holes,
      height: z.number().positive().describe("how far up the copy stands (mm)"),
      scale: z.number().positive().describe("the copy's size, 1 = the outline's"),
      about: z
        .array(z.number())
        .length(2)
        .optional()
        .describe("point [x,y] the copy is drawn about; [0,0] if omitted"),
      origin: z
        .array(z.number())
        .length(3)
        .optional()
        .describe("where [0,0] of the outline is [x,y,z] (mm)"),
      x_axis: z.array(z.number()).length(3).optional().describe("the outline's x"),
      y_axis: z
        .array(z.number())
        .length(3)
        .optional()
        .describe("the outline's y, square to x_axis; up is x × y"),
      name: z.string().optional().describe("display name"),
    },
    async (args) => {
      try {
        const r = await api("POST", "/api/geometry/scaled_loft", args);
        const id = r.solid_id ?? (await newestPartId());
        return await okp(
          {
            object_uuid: r.object?.id ?? null, // operand for boolean / transform
            part_id: id,
            ...stepOf(r),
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
    "path_sweep",
    "Outline following a smooth spline in space: bent bars, tubes, " +
      "handles, ducts. Says how far its walls are off.",
    {
      outer,
      holes,
      path: z
        .object({
          control_points: z.array(z.array(z.number()).length(3)).min(2),
          degree: z.number().int().optional(),
          knots: z.array(z.number()).optional(),
          weights: z.array(z.number()).optional(),
        })
        .describe("spline the outline follows, starting at its [0,0]; an even clamped cubic if only points"),
      x_axis: z
        .array(z.number())
        .length(3)
        .optional()
        .describe("which way the outline's x points at the start; any if omitted"),
      twist_deg: z.number().optional().describe("turn about the path by its end (degrees)"),
      name: z.string().optional().describe("display name"),
    },
    async (args) => {
      try {
        const r = await api("POST", "/api/geometry/path_sweep", args);
        const id = r.solid_id ?? (await newestPartId());
        return await okp(
          {
            object_uuid: r.object?.id ?? null, // operand for boolean / transform
            part_id: id,
            ...stepOf(r),
            walls_off_by_mm: r.walls_off_by_mm ?? null,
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
}
