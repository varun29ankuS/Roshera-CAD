/** Perception tools — the agent's eyes: renders, X-rays, sections, certs. */

import type { ToolHost } from "../registry.js";
import { z } from "zod";
import { certificateTable } from "../cert_table.js";
import { api, ok, fail, ApiError, imageFreshness, recordImageSent, lastPartMutationTurn, lastGlobalMutationTurnValue, PART_ID_DOC } from "../core.js";

export function registerPerceptionTools(server: ToolHost) {
  server.tool(
    "render_part",
    "SEE a part as an image, from any side (az/el degrees). mode ids: color→face_id legend; " +
      "diagnostic: defects; depth/normals: G-buffer.",
    {
      part_id: z.number().int().describe("part id (list_parts)"),
      mode: z
        .enum(["shaded", "ids", "depth", "normals", "diagnostic"])
        .default("shaded")
        .describe("render channel"),
      view: z.enum(["iso", "front", "top", "right"]).default("iso").describe("camera view"),
      size: z.number().int().min(64).max(2048).default(512).describe("image size in px"),
      az: z.number().optional(),
      el: z.number().optional(),
    },
    async ({ part_id, mode, view, size, az, el }) => {
      try {
        // Only the angles given are sent: one without the other is the
        // route's to refuse, naming the missing one -- never `el=undefined`.
        const orbit =
          (az !== undefined ? `&az=${az}` : "") + (el !== undefined ? `&el=${el}` : "");
        const r = await api(
          "GET",
          `/api/agent/parts/${part_id}/render?mode=${mode}&view=${view}&size=${size}${orbit}`,
        );
        // IMAGE EXPIRY (turn-count + mutation, see core.ts): resend real pixels
        // only when this exact view is new, the part changed since the last
        // look, or the TTL window elapsed — otherwise withhold pixels and say
        // so explicitly (never silently drop them).
        const imgKey = `render_part:${part_id}:${mode}:${view}${orbit}`;
        const watermark = lastPartMutationTurn(part_id);
        const fresh = imageFreshness(imgKey, watermark);
        const content: any[] = [];
        if (fresh.send) {
          content.push({ type: "image", data: r.png_base64, mimeType: "image/png" });
          recordImageSent(imgKey, watermark, `render_part part_id=${part_id} mode=${mode} view=${view}`);
        } else {
          content.push({ type: "text", text: `IMAGE UNCHANGED — ${fresh.note}` });
        }
        if (mode === "ids") {
          content.push({
            type: "text",
            text: `face legend (rgb → face_id): ${JSON.stringify(r.face_legend)}`,
          });
        }
        if (r?.guidance && typeof r.guidance === "object") {
          // The look as evidence of the part's reading (agent guidance).
          content.push({ type: "text", text: `reading: ${JSON.stringify(r.guidance)}` });
        }
        if (mode === "diagnostic") {
          content.push({
            type: "text",
            text:
              `defects — open_edges (red hole rims, missing faces): ${r.open_edges}; ` +
              `nonmanifold_edges (magenta, overlapping faces): ${r.nonmanifold_edges}. ` +
              `Both 0 = watertight. Front-face culled, so missing/flipped faces read as see-through holes.`,
          });
        }
        return { content };
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "ground_truth",
    "The kernel's OWN account of a part: PROVENANCE (designed surface vs bare " +
      "primitive), the validity certificate (brep_valid, watertight, manifold, " +
      "euler, sound), and the display-mesh verdict. ENFORCED FRESHNESS: this " +
      "never silently recomputes a stale answer — if the part was mutated (or " +
      "never certified) since its last full verification, `status` reads " +
      "`\"stale\"` and `sound` is `false` (never the old passing verdict, never " +
      "a fabricated fresh one); call verify_part to clear it. `designed:false` " +
      "or `sound:false` (incl. `status:\"stale\"`) = stop and fix.",
    { part_id: z.number().int().describe(PART_ID_DOC) },
    async ({ part_id }) => {
      try {
        return ok(await api("GET", `/api/agent/parts/${part_id}/truth`));
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "occupancy_view",
    "Non-deceivable SDF X-ray: a slice-stack ('#'=solid, '.'=empty) sampled " +
      "from the EXACT solid — reveals internal cavities, wall thickness and " +
      "through-holes a render hides. Each layer is a z-slice (rows y, cols x).",
    {
      part_id: z.number().int().describe(PART_ID_DOC),
      n: z
        .number()
        .int()
        .optional()
        .default(20)
        .describe("grid resolution per axis (clamped to 4..48)"),
    },
    async ({ part_id, n }) => {
      try {
        const r = await api("GET", `/api/agent/parts/${part_id}/occupancy?n=${n}`);
        const summary = `occupancy n=${r.n} dims=${JSON.stringify(r.dims)} fill_fraction=${r.fill_fraction.toFixed(3)} bbox=${JSON.stringify(r.bbox)}`;
        return {
          content: [
            { type: "text" as const, text: summary },
            { type: "text" as const, text: r.slices },
          ],
        };
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "scene_view",
    "SEE THE WHOLE SCENE: composite every part into one auto-framed image from " +
      "an orbit camera (azimuth/elevation, world-Z up). mode 'diagnostic' " +
      "highlights open (red) / non-manifold (magenta) edges.",
    {
      az: z.number().default(35).describe("azimuth degrees around world Z"),
      el: z.number().default(20).describe("elevation degrees above the horizon"),
      mode: z
        .enum(["shaded", "ids", "depth", "normals", "diagnostic"])
        .default("shaded")
        .describe("render channel"),
      size: z.number().int().min(64).max(2048).default(720).describe("image size in px"),
      quality: z
        .enum(["coarse", "medium", "fine"])
        .default("medium")
        .describe("coarse=fast, fine=resolve curved silhouettes"),
    },
    async ({ az, el, mode, size, quality }) => {
      try {
        const r = await api(
          "GET",
          `/api/agent/scene/orbit?az=${az}&el=${el}&mode=${mode}&size=${size}&quality=${quality}`,
        );
        // IMAGE EXPIRY: scene_view composites EVERY part, so its cache watermark
        // is the GLOBAL mutation turn (any part created/changed/deleted since
        // the last scene look invalidates it), not any single part's.
        const imgKey = `scene_view:${mode}:${az}:${el}:${quality}`;
        const watermark = lastGlobalMutationTurnValue();
        const fresh = imageFreshness(imgKey, watermark);
        const content: any[] = [];
        if (fresh.send) {
          content.push({ type: "image" as const, data: r.png_base64, mimeType: "image/png" });
          recordImageSent(imgKey, watermark, `scene_view az=${az} el=${el} mode=${mode}`);
        } else {
          content.push({ type: "text" as const, text: `IMAGE UNCHANGED — ${fresh.note}` });
        }
        content.push({
          type: "text" as const,
          text: `scene az=${az}° el=${el}° dir=${JSON.stringify(r.dir)} open=${r.open_edges} nm=${r.nonmanifold_edges}`,
        });
        return { content };
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "verify_part",
    "EXPLICIT FULL CERTIFICATE — the expensive checks the ambient verdict " +
      "skips (brep_valid, watertight, manifold, self-intersection-free, " +
      "construction/tessellation/mesh-quality) plus a diagnostic image " +
      "(red=open, magenta=non-manifold). The ONLY call that clears staleness: " +
      "after a boolean/blend/multi-feature build, ground_truth reads stale and " +
      "dfm_check/export_part refuse (422) until this runs — call it before " +
      "trusting or shipping the result. Then verify_claim the invariants you " +
      "declared up front.",
    {
      part_id: z.number().int().describe("part id (list_parts)"),
      view: z.enum(["iso", "front", "top", "right"]).default("iso").describe("camera view for the diagnostic image"),
    },
    async ({ part_id, view }) => {
      try {
        // EXPLICIT FULL CERT: ?full=1 runs the complete (O(n²)) certificate. This
        // is the verify path, so the full budget (TIMEOUT_MS) applies — we WANT the
        // expensive checks here. Image + display-mesh counts from the render.
        const p = await api("GET", `/api/agent/parts/${part_id}/perception?full=1`);
        const r = await api(
          "GET",
          `/api/agent/parts/${part_id}/render?mode=diagnostic&view=${view}&size=720`,
        );
        const cert = p?.cert ?? null;
        const valid = (cert?.brep_valid ?? p.valid) === true;
        const sound = p?.sound === true;
        const meshClean = r.open_edges === 0 && r.nonmanifold_edges === 0;
        const answer = {
                  part_id,
                  sound,
                  brep_valid: valid,
                  brep_watertight: (cert?.watertight ?? p.watertight) === true,
                  manifold: cert?.manifold ?? null,
                  // Every shell faces out of the material; the witness names
                  // any shell enclosing volume of the wrong sign for its role.
                  shells_outward: cert?.shells_outward ?? null,
                  misoriented_shells: cert?.misoriented_shells ?? null,
                  self_intersection_free: cert?.self_intersection_free ?? null,
                  tessellation_clean: cert?.tessellation_clean ?? null,
                  mesh_quality_clean: cert?.mesh_quality_clean ?? null,
                  construction_consistent: cert?.construction_consistent ?? null,
                  // Dual-eye gate: "consistent" | "inconsistent" | "not_applicable".
                  // Feeds `sound` — an inconsistent dual-eye means the B-Rep cert and the
                  // mesh cert disagree; the solid is flagged UNSOUND.
                  eyes_consistent: cert?.eyes_consistent ?? "not_applicable",
                  // Topology certificate: the Betti numbers (lumps, tunnels,
                  // voids) from the exact B-Rep and from the mesh, and whether
                  // they agree — "consistent" | "inconsistent" | "not_run"
                  // (an older server that does not send it: not run).
                  topology_consistent: cert?.topology_consistent ?? "not_run",
                  topology: cert?.topology ?? null,
                  verdict: p?.verdict ??
                    (!valid
                      ? "BROKEN — B-Rep invalid (a real topological defect; see the image)"
                      : meshClean
                        ? "OK — valid closed solid"
                        : "OK — valid solid; display mesh has tessellation T-junctions only (not a defect)"),
                  display_mesh: {
                    open_edges: r.open_edges,
                    nonmanifold_edges: r.nonmanifold_edges,
                    note: "display tessellation quality only — does NOT determine validity",
                  },
                  dims: p.dims ?? null,
                  // Advisory dual-eye reconcile report. {"status":"pending"} when the async
                  // worker has not yet completed for the current solid state. When ready:
                  // {status, discrepancies:[{severity, kind, description}], coverage:{seen,total}}.
                  reconcile: p?.reconcile ?? { status: "pending" },
                  cert: cert ?? undefined,
                  // DOCUMENT-level context beside this part's own verdict — present ONLY
                  // when the backend's durability_status reads Quarantined (a slice of
                  // this document's history could not be replayed and was refused, not
                  // silently served). `sound`/`verdict` above stay a true statement about
                  // THIS solid; this never rewrites them. Absent = nothing withheld.
                  durability: p?.durability ?? undefined,
        };
        return {
          content: [
            // The certificate one check per line, verdict at the right edge
            // (Varun, 2026-11-26) -- read first; the JSON below carries the
            // same facts for programs.
            {
              type: "text",
              text: certificateTable({
                ...answer,
                part: p?.name ?? undefined,
                face_count: p?.face_count,
                open_edges: p?.open_edges,
                nonmanifold_edges: p?.nonmanifold_edges,
                euler_characteristic: p?.euler_characteristic,
              }),
            },
            { type: "text", text: JSON.stringify(answer, null, 2) },
            { type: "image", data: r.png_base64, mimeType: "image/png" },
          ],
        };
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "get_pointer",
    "What is the HUMAN pointing at in the viewport? Returns their latest click " +
      "(object, face_id, world position) + hover report. Grounds 'this face / here'.",
    {},
    async () => {
      try {
        return ok(await api("GET", "/api/agent/pointer"));
      } catch (e) {
        if (e instanceof ApiError && e.status === 404) {
          return ok({ pointer: null, note: "user has not clicked anything yet" });
        }
        return fail(e);
      }
    },
  );

  server.tool(
    "user_context",
    "The PERSON's live attention in their open app, by persistent id: the part/face/edge/vertex under their cursor and the ones they picked, plus active tool and history feature. state live|stale|paused|none; an entity that no longer resolves says why. Read it before acting on 'this', 'here', 'that one'.",
    {},
    async () => {
      try {
        return ok(await api("GET", "/api/agent/user-context"));
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "section_view",
    "CUTAWAY: slice a part with a plane (point `p` + `normal`); returns the " +
      "cross-section image + section area. SEE a hollow interior, wall thickness, bores.",
    {
      part_id: z.number().int().describe("part id (list_parts)"),
      p: z
        .array(z.number()).length(3)
        .default([0, 0, 0])
        .describe("a point on the cutting plane [x,y,z] mm"),
      normal: z
        .array(z.number()).length(3)
        .default([1, 0, 0])
        .describe("the cutting-plane normal [x,y,z]"),
    },
    async ({ part_id, p, normal }) => {
      try {
        const q = `nx=${normal[0]}&ny=${normal[1]}&nz=${normal[2]}&px=${p[0]}&py=${p[1]}&pz=${p[2]}`;
        const r = await api("GET", `/api/agent/parts/${part_id}/section?${q}`);
        // IMAGE EXPIRY: a section cut of `part_id` depends only on that part's
        // own geometry, so its cache watermark is that part's mutation turn.
        const imgKey = `section_view:${part_id}:${p.join(",")}:${normal.join(",")}`;
        const watermark = lastPartMutationTurn(part_id);
        const fresh = imageFreshness(imgKey, watermark);
        const content: any[] = [];
        if (fresh.send) {
          content.push({ type: "image" as const, data: r.png_base64, mimeType: "image/png" });
          recordImageSent(imgKey, watermark, `section_view part_id=${part_id} p=${p.join(",")} normal=${normal.join(",")}`);
        } else {
          content.push({ type: "text" as const, text: `IMAGE UNCHANGED — ${fresh.note}` });
        }
        content.push({
          type: "text" as const,
          text: `section area=${r.section_area?.toFixed?.(2)} extent_u=${r.extent_u?.toFixed?.(2)} extent_v=${r.extent_v?.toFixed?.(2)} units=${r.units}`,
        });
        return { content };
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "dimension_part",
    "DIMENSION a part in one call: a 2×2 multi-view image with leader+label " +
      "callouts AND a structured table (id, kind, value, face ids, 3D anchor), " +
      "including POSITION rows (each bore/boss axis's X/Y offsets from a NAMED " +
      "datum). Values off analytic surfaces, never pixels. Labels follow document_units.",
    { part_id: z.number().int().describe(PART_ID_DOC) },
    async ({ part_id }) => {
      try {
        const r = await api("GET", `/api/agent/parts/${part_id}/dimensions`);
        const dims: any[] = r.dimensions ?? [];
        const rows = dims
          .map((d: any) => {
            const base = `${d.id}  ${d.label}  (${d.kind} ${d.value.toFixed(2)}${
              d.unit === "deg" ? "°" : ""
            })  faces=[${d.entities.join(",")}]  @[${d.anchor
              .map((c: number) => c.toFixed(1))
              .join(", ")}]`;
            return d.datum
              ? `${base}  from ${d.datum.name} @[${d.datum.origin
                  .map((c: number) => c.toFixed(1))
                  .join(", ")}]`
              : base;
          })
          .join("\n");
        const overall = `overall L×W×H = ${r.dims.l.toFixed(2)} × ${r.dims.w.toFixed(
          2,
        )} × ${r.dims.h.toFixed(2)} ${r.units}`;
        // One line naming each distinct datum so the reference is explicit.
        const datums = [
          ...new Map(
            dims
              .filter((d: any) => d.datum)
              .map((d: any) => [JSON.stringify(d.datum.origin), d.datum]),
          ).values(),
        ]
          .map(
            (dt: any) =>
              `datum: ${dt.name} (${dt.kind}) @[${dt.origin
                .map((c: number) => c.toFixed(1))
                .join(", ")}]`,
          )
          .join("\n");
        const text = datums ? `${overall}\n${datums}\n${rows}` : `${overall}\n${rows}`;
        return {
          content: [
            { type: "image" as const, data: r.png_base64, mimeType: "image/png" },
            { type: "text" as const, text },
          ],
        };
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "measure_faces",
    "MEASURE the exact relation of two faces (or inspect one): plane‖plane → " +
      "distance; angled planes → dihedral (0–180°); parallel cylinder axes → " +
      "centre distance (bolt circles); axis ⟂ plane → axis-to-plane distance; " +
      "one cylinder → Ø; one plane → area+normal. Kernel-exact; REFUSES on " +
      "skew/consumed faces. Face ids from select_face / render 'ids'.",
    {
      part_a: z.number().int().describe("kernel part id of the first face's solid"),
      face_a: z.number().int().describe("first face id"),
      part_b: z.number().int().optional().describe("second face's solid (omit with face_b for single-face info)"),
      face_b: z.number().int().optional().describe("second face id (omit for single-face info)"),
    },
    async ({ part_a, face_a, part_b, face_b }) => {
      try {
        const body: Record<string, unknown> = {
          a: { part_id: part_a, kind: "face", id: face_a },
          b:
            face_b !== undefined
              ? { part_id: part_b ?? part_a, kind: "face", id: face_b }
              : null,
        };
        const r = await api("POST", "/api/agent/measure", body);
        return ok({
          kind: r.kind,
          relation: r.relation ?? null,
          value: r.value,
          unit: r.unit,
          label: r.label,
          anchor: r.anchor,
          direction: r.direction ?? null,
          entities: r.entities,
        });
      } catch (e) {
        // Surface kernel refusals (422) with the verbatim reason — the honest
        // "cannot measure that" answer, distinct from transport errors.
        if (e instanceof ApiError && (e.status === 422 || e.status === 404)) {
          try {
            const body = JSON.parse(e.body);
            return fail(new Error(`REFUSED: ${body.reason ?? e.body}`));
          } catch {
            return fail(e);
          }
        }
        return fail(e);
      }
    },
  );

  server.tool(
    "part_coverage",
    "COVERAGE honesty: which faces the 4 standard views SHOW vs leave unseen — " +
      "so you know when to request another camera angle.",
    { part_id: z.number().int().describe(PART_ID_DOC) },
    async ({ part_id }) => {
      try {
        return ok(await api("GET", `/api/agent/parts/${part_id}/coverage`));
      } catch (e) {
        return fail(e);
      }
    },
  );

  server.tool(
    "guide_attention",
    "GUIDE the person's attention: drive their open app -- switch workspace, move the camera, select a feature (lit, arrowed, sizes), highlight faces, jump the history slider -- under a pausable 'Claude is showing you' bar with your caption. Changes no geometry; delivered_to 0 = no app open.",
    {
      action: z
        .enum(["workspace", "view", "feature", "faces", "step"])
        .describe("what to show"),
      mode: z.enum(["part", "assembly", "drawing", "dfm", "simulate"]).optional().describe("workspace: which one"),
      view: z
        .enum(["iso", "front", "back", "top", "bottom", "left", "right", "fit"])
        .optional()
        .describe("camera: which side, or fit"),
      name: z.string().optional().describe("feature: its name in the history (e.g. Bore)"),
      anchor: z.number().int().optional().describe("feature: its anchor step (instead of a name)"),
      solid_id: z.number().int().optional().describe("faces: the part id"),
      face_ids: z.array(z.number().int()).optional().describe("faces: kernel face ids"),
      sequence: z.number().int().optional().describe("step: the history step to show"),
      caption: z.string().optional().describe("one line the person reads: what you point at and why"),
    },
    async (args) => {
      try {
        // Only the fields the action uses travel: the server refuses unknown
        // ones, and an absent optional is not sent as null.
        const body = Object.fromEntries(Object.entries(args).filter(([, v]) => v !== undefined))
        return ok(await api("POST", "/api/agent/show", body));
      } catch (e) {
        return fail(e);
      }
    },
  );
}
