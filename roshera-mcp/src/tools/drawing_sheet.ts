/**
 * The sheet read compactly, and the sheet as a document (drawing tools
 * slice 1, vault spec 2026-12-03 H2-H6 and A2/A3/B1).
 *
 * Perception, three readings of ONE kernel composition (api-server
 * drawing_composition.rs) plus the certificate:
 *   drawing_layout_summary  GET /api/drawings/{id}/layout-summary
 *   drawing_issues          GET /api/drawings/{id}/issues
 *   drawing_score           GET /api/drawings/{id}/score
 *   drawing_certificate     GET /api/drawings/{id}/certificate
 *
 * The sheet as a document, over the existing drawing_mgr routes:
 *   drawing_add_view        POST   /api/drawings/{id}/views
 *                           POST   /api/drawings/{id}/views/chosen
 *   drawing_list            GET    /api/drawings
 *   drawing_get             GET    /api/drawings/{id}
 *   drawing_delete          DELETE /api/drawings/{id}   (confirm: true)
 *   drawing_rename          PATCH  /api/drawings/{id}/rename
 *
 * What its locations are measured from:
 *   drawing_scheme          GET, PATCH, DELETE /api/drawings/{id}/scheme
 *
 * Every tool that changes a sheet answers the route's delta and warning
 * through deltaReport (drawing_delta.ts).
 */

import type { ToolHost } from "../registry.js";
import { z } from "zod";
import { api, ok, fail, CONFIRM, confirmationRequired } from "../core.js";
import { deltaReport } from "../drawing_delta.js";

const drawingIdArg = z.string().uuid().describe("drawing_id from make_drawing");

/** How many issues the text lists (all ride structuredContent). */
const SHOWN_ISSUES = 40;
/** How many omissions the certificate's text lists. */
const SHOWN_OMISSIONS = 20;
/** How many missing station groups per axis the certificate's text lists. */
const SHOWN_MISSING = 5;
/** How many free or repeated places the certificate's text lists, of each. */
const SHOWN_PLACES = 12;

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** One issue as the agent reads it. */
function issueRow(i: any) {
  return {
    id: i?.id,
    kind: i?.kind,
    severity: i?.severity,
    where: i?.space ?? i?.view ?? "the sheet",
    box: i?.box ?? null,
    elements: i?.elements ?? [],
    ...(Array.isArray(i?.texts) && i.texts.length > 0 ? { texts: i.texts } : {}),
    message: i?.message,
    fix: i?.fix ?? null,
  };
}

/** The station graph's verdict compactly: the per-axis lines and the groups nothing locates. */
function stationsOf(sc: any) {
  if (!sc || typeof sc !== "object") return null;
  const axes: any[] = Array.isArray(sc.per_axis) ? sc.per_axis : [];
  return {
    summary: Array.isArray(sc.summary) ? sc.summary : [],
    missing: axes
      .filter((a) => Array.isArray(a?.missing) && a.missing.length > 0)
      .map((a) => ({
        axis: a.axis,
        located: `${a.located} of ${a.stations}`,
        groups: a.missing.slice(0, SHOWN_MISSING).map((m: any) => ({
          offsets_mm: (m?.offsets ?? []).map((o: number) => +Number(o).toFixed(3)),
          faces: m?.faces ?? [],
        })),
        more: Math.max(0, a.missing.length - SHOWN_MISSING),
      })),
    not_covered_faces: Array.isArray(sc.not_covered) ? sc.not_covered.length : 0,
    synthetic_origin: sc.synthetic_origin ?? null,
  };
}

/** What is still free and what is said twice, as the certificate words it. */
function locationsOf(l: any) {
  if (!l || typeof l !== "object") return null;
  const lines = (notes: any) => {
    const all: any[] = Array.isArray(notes) ? notes : [];
    return {
      count: all.length,
      first: all.slice(0, SHOWN_PLACES).map((n) => (n?.axis ? `${n.axis}: ${n.says}` : n?.says)),
    };
  };
  return {
    measured_by_a_scheme: l.by_scheme === true,
    every_feature_placed_exactly_once: l.exactly_once === true,
    still_free: lines(l.still_free),
    said_twice: lines(l.said_twice),
  };
}

/** A place as the tool takes it ([] corner, [face], [face, face] midway) for the route. */
function placeOf(faces: number[]) {
  if (faces.length === 0) return "part_end";
  return faces.length === 1 ? { face: faces[0] } : { between: faces };
}

const placeArg = (what: string) => z.array(z.number().int()).max(2).describe(what);

export function registerDrawingSheetTools(server: ToolHost): void {
  // ── drawing_layout_summary ─────────────────────────────────────────────
  server.tool(
    "drawing_layout_summary",
    "WHERE EVERYTHING IS ON A SHEET, in under 2,000 tokens: the paper, scales and fill " +
      "(the quality check's sheet_utilization), each view's id, kind, scale, cell box, " +
      "geometry box and CENTRE (the point drawing_move_view's `to` moves) and its " +
      "dimension bands (depth, lanes, count), the five largest FREE regions, the title " +
      "block, notes and tables, and how many dimensions are placed and unplaced. Boxes " +
      "are [x0, y0, x1, y1] paper mm, y down. Read it before moving or adding a view.",
    { drawing_id: drawingIdArg },
    async ({ drawing_id }) => {
      try {
        const r = await api("GET", `/api/drawings/${drawing_id}/layout-summary`);
        return ok(r);
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_issues ─────────────────────────────────────────────────────
  server.tool(
    "drawing_issues",
    "EVERY LAYOUT ISSUE ON A SHEET as a list: the space map's findings (rows out of " +
      "line, lanes off pitch, text too close or too small, crowding, empty paper, " +
      "floating tables, leader angles, trailing zeros, datum symbols off their feature) " +
      "and the quality check's issues (overlaps, an under-filled sheet, ...; an export " +
      "refuses an error), each with a stable id (an edit's delta names the ids it adds " +
      "and removes), its kind, where it is (space, box), the elements it names by id, and " +
      "`fix`: the tools that fix its kind ([] = no tool does yet). The two optional " +
      "filters narrow the list.",
    {
      drawing_id: drawingIdArg,
      view: z.string().optional().describe("only the issues in this view (name, e.g. FRONT)"),
      severity: z.enum(["error", "warning"]).optional().describe("only issues of this severity"),
    },
    async ({ drawing_id, view, severity }) => {
      try {
        const r = await api("GET", `/api/drawings/${drawing_id}/issues`);
        const all: any[] = Array.isArray(r?.issues) ? r.issues : [];
        const wanted = all.filter(
          (i) =>
            (view === undefined || String(i?.view ?? "").toUpperCase() === view.toUpperCase()) &&
            (severity === undefined || i?.severity === severity),
        );
        const compact = {
          drawing_id,
          count: wanted.length,
          of: all.length,
          errors: wanted.filter((i) => i?.severity === "error").length,
          issues: wanted.slice(0, SHOWN_ISSUES).map(issueRow),
          more: Math.max(0, wanted.length - SHOWN_ISSUES),
        };
        return {
          content: [{ type: "text" as const, text: JSON.stringify(compact, null, 2) }],
          structuredContent: { ...compact, response: r },
        };
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_score ──────────────────────────────────────────────────────
  server.tool(
    "drawing_score",
    "THE COMPOSITION NUMBERS of a sheet, each with its definition: fill, cover, grade " +
      "(worst space) and spaces below the bar, the space map's errors and warnings, the " +
      "quality check's errors (an export refuses them) and warnings, ink past the frame, " +
      "placed and unplaced dimensions, the smallest capital height against the one this " +
      "paper asks. No overall score: nothing measures one.",
    { drawing_id: drawingIdArg },
    async ({ drawing_id }) => {
      try {
        const r = await api("GET", `/api/drawings/${drawing_id}/score`);
        return ok(r);
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_certificate ────────────────────────────────────────────────
  server.tool(
    "drawing_certificate",
    "THE SHEET'S CERTIFICATE against the live part, compact: sound (every value it " +
      "states re-measures true), complete (it leaves nothing out unsigned), the verdict " +
      "counts, the first omissions (id, label, where, reason; waived ones name who), and " +
      "the station graph: per axis how many of the part's stations (planes, feature " +
      "axes) the sheet locates, and the groups nothing locates (offsets, ids); and " +
      "locations: what is still free and what is said twice, by feature name.",
    { drawing_id: drawingIdArg },
    async ({ drawing_id }) => {
      try {
        const r = await api("GET", `/api/drawings/${drawing_id}/certificate`);
        if (typeof r?.sound !== "boolean") {
          const out = {
            drawing_id,
            certificate: null,
            unavailable_reason: r?.unavailable_reason ?? "the certificate was not read",
            owner: r?.owner ?? null,
          };
          return ok(out);
        }
        const omissions: any[] = Array.isArray(r.omissions) ? r.omissions : [];
        const counts: Record<string, number> = {};
        for (const [k, v] of Object.entries(r.counts ?? {})) {
          if (typeof v === "number" && v !== 0) counts[k] = v;
        }
        const out = {
          drawing_id,
          sound: r.sound,
          complete: r.complete,
          counts,
          omission_summary: r.omission_summary ?? [],
          omissions: omissions.slice(0, SHOWN_OMISSIONS).map((o) => ({
            id: o?.key ?? `${o?.view}|${o?.kind}|${o?.label}`,
            label: o?.label,
            kind: o?.kind,
            view: o?.view,
            reason: o?.reason,
            waived_by: o?.waiver?.by ?? null,
          })),
          omissions_more: Math.max(0, omissions.length - SHOWN_OMISSIONS),
          stations: stationsOf(r.station_completeness),
          locations: locationsOf(r.locations),
          layout: { passed: r.quality?.passed ?? null, issues: (r.quality?.issues ?? []).length },
          missing_part: r.missing_part ?? null,
          solid_soundness: r.solid_soundness ?? [],
        };
        return ok(out);
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_add_view ───────────────────────────────────────────────────
  server.tool(
    "drawing_add_view",
    "ADD A VIEW to a sheet: another view (front, top, right, left, bottom, isometric) " +
      "of the part already on it, taken `like_view` (a view's name or id: its part and " +
      "scale). Omit position_mm and the kernel puts it on its projection line from " +
      "like_view where there is room, else on the nearest free paper (refused when " +
      "there is none). position_mm is the view's ORIGIN, y up from the paper's bottom " +
      "edge -- not drawing_move_view's geometry centre. Answers the delta and warning. " +
      "Or give ONE of section, detail, square_to instead of name and projection: a cut " +
      "through named faces of like_view, an enlarged region round faces of it, or the part " +
      "seen square to a slanted flat face. The kernel letters it and marks it on like_view; " +
      "it follows the part. redraws draws an existing lettered view again.",
    {
      drawing_id: drawingIdArg,
      name: z.string().min(1).optional().describe("the new view's name, e.g. LEFT (with projection)"),
      projection: z
        .enum(["front", "top", "right", "left", "bottom", "isometric"])
        .optional()
        .describe("the view's direction"),
      section: z
        .object({
          through: z
            .array(z.number().int())
            .min(1)
            .max(2)
            .describe(
              "face ids: one hole or boss (its axis), two of them (both axes), one flat face " +
                "with offset_mm, or two parallel flat faces (midway)",
            ),
          along: z
            .enum(["horizontal", "vertical"])
            .optional()
            .describe("the line's direction through ONE round face seen end-on"),
          offset_mm: z.number().optional().describe("how far into the part from ONE flat face"),
          then: z
            .array(
              z.object({
                through: z.array(z.number().int()).min(1).max(2),
                offset_mm: z.number().optional(),
              }),
            )
            .optional()
            .describe("more parallel cuts for one STEPPED section; the kernel places the steps"),
          half: z
            .boolean()
            .optional()
            .describe("cut only to the centre of the ONE round face named; the rest seen from outside"),
          flip: z.boolean().optional().describe("seen from the other side"),
        })
        .optional()
        .describe("cut the part along a line on like_view"),
      detail: z
        .object({ around: z.array(z.number().int()).min(1).describe("face ids to enlarge") })
        .optional()
        .describe("enlarge a region of like_view"),
      square_to: z
        .object({ face: z.number().int().describe("a slanted flat face") })
        .optional()
        .describe("see a slanted flat face true to size; like_view carries the arrow"),
      redraws: z
        .string()
        .optional()
        .describe("a section, detail or arrow view (name or id) to draw again as this"),
      like_view: z.string().describe("a view on the sheet (name or id) whose part and scale the new view takes"),
      position_mm: z
        .array(z.number())
        .length(2)
        .optional()
        .describe(
          "the view's ORIGIN on the paper [x, y] mm, y UP from the bottom edge (not drawing_move_view's geometry centre); omit to let the kernel place it",
        ),
      scale: z.number().positive().optional().describe("ISO 5455 ratio (0.5 = 1:2); omitted = like_view's"),
    },
    async ({
      drawing_id,
      name,
      projection,
      section,
      detail,
      square_to,
      redraws,
      like_view,
      position_mm,
      scale,
    }) => {
      try {
        const chosen = [section, detail, square_to].filter((v) => v !== undefined).length;
        const principal = name !== undefined && projection !== undefined;
        if (chosen > 1 || (chosen === 1) === (name !== undefined || projection !== undefined)) {
          return fail(
            new Error("give name and projection, or exactly one of section, detail, square_to"),
          );
        }
        if (chosen === 0 && !principal) {
          return fail(new Error("a principal view needs both name and projection"));
        }
        if (chosen === 0 && redraws !== undefined) {
          return fail(new Error("redraws goes with section, detail or square_to"));
        }
        if (chosen === 1) {
          const view = section
            ? {
                shows: "section",
                on: like_view,
                cuts: [
                  { through: section.through, along: section.along, offset_mm: section.offset_mm },
                  // A round face seen end-on has no direction of its own: the
                  // first cut's, for the cuts of one section are parallel.
                  ...(section.then ?? []).map((c) => ({
                    ...c,
                    along: c.through.length === 1 && c.offset_mm === undefined ? section.along : undefined,
                  })),
                ],
                flip: section.flip ?? false,
                half: section.half,
              }
            : detail
              ? { shows: "detail", on: like_view, around: detail.around }
              : { shows: "square_to", face: square_to?.face, on: like_view };
          const r = await api(
            "POST",
            `/api/drawings/${drawing_id}/views/chosen`,
            { view, redraws, position_mm, scale },
            180_000,
          );
          const { warning, delta } = deltaReport(r);
          return ok({
            warning,
            drawing_id,
            done: r?.done ?? null,
            view: r?.views?.[0] ?? null,
            certificate: r?.feedback,
            delta,
          });
        }
        let likeId = like_view;
        if (!UUID_RE.test(like_view)) {
          const s = await api("GET", `/api/drawings/${drawing_id}/layout-summary`);
          const views: any[] = Array.isArray(s?.views) ? s.views : [];
          const hit = views.find(
            (v) =>
              String(v?.name).toUpperCase() === like_view.toUpperCase() ||
              String(v?.space).toUpperCase() === like_view.toUpperCase(),
          );
          if (!hit) {
            return fail(
              new Error(
                `no view '${like_view}' on drawing ${drawing_id}; its views are ${views
                  .map((v) => v?.name)
                  .join(", ")}`,
              ),
            );
          }
          likeId = hit.id;
        }
        const body: Record<string, unknown> = {
          name,
          like_view: likeId,
          projection: { kind: projection },
        };
        if (position_mm !== undefined) body.position_mm = position_mm;
        if (scale !== undefined) body.scale = scale;
        const r = await api("POST", `/api/drawings/${drawing_id}/views`, body, 180_000);
        const { warning, delta } = deltaReport(r);
        return ok({
          warning,
          drawing_id,
          view_id: r?.view_id ?? null,
          name,
          aligned: r?.aligned ?? null,
          certificate: r?.feedback
            ? { before: r.feedback.certificate_before ?? null, after: r.feedback.certificate_after ?? null }
            : null,
          delta,
        });
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_scheme ─────────────────────────────────────────────────────
  server.tool(
    "drawing_scheme",
    "WHAT A DRAWING SHEET'S LOCATION DIMENSIONS ARE MEASURED FROM: set its datum faces " +
      "and the hole table origin instead of the part's corner. `set` states every location " +
      "of the drawing again, each feature once, from the faces you name: the ones the part " +
      "is held or fitted by. Holes measured straight from the datums go in the hole table, " +
      "whose 0,0 is there. Sizes and their tolerances stay. A place is a list of face ids: " +
      "[] the corner, [face] a flat face or a round one's axis, [face, face] midway (drawn " +
      "as a centre line). Groups say what is measured another way: chain, equal pitch, " +
      "symmetric, polar. Refused, with the reason, when it is not so on the part or the " +
      "sheet cannot show it. `clear` measures from the corner again. `read` gives the " +
      "scheme, what is still free and what is said twice. Undoable; follows the part.",
    {
      drawing_id: drawingIdArg,
      action: z.enum(["read", "set", "clear"]).describe("what to do"),
      x: placeArg("set: the datum for X; omitted = the corner").optional(),
      y: placeArg("set: the datum for Y; omitted = the corner").optional(),
      z: placeArg("set: the datum for Z; omitted = the corner").optional(),
      groups: z
        .array(
          z.object({
            name: z.string().min(1).describe("what the group is called in answers"),
            features: z.array(z.number().int()).min(1).describe("face ids of its features"),
            along: z
              .enum(["x", "y", "z"])
              .optional()
              .describe("the one axis this holds for; omitted = all"),
            how: z
              .enum(["from_datum", "chain", "equal_chain", "symmetric", "polar"])
              .describe(
                "chain: each from the one before; equal_chain: one counted pitch; symmetric: " +
                  "pairs either side of `about`; polar: a full circle of equally spaced holes",
              ),
            about: placeArg("symmetric: the place they lie either side of").optional(),
            centre: z.number().int().optional().describe("polar: the round face it goes round"),
            angle_from: z
              .enum(["x", "y", "z"])
              .optional()
              .describe("polar: the direction the first angle is read from; omitted = x"),
          }),
        )
        .optional()
        .describe("set: features not measured straight from the datums"),
    },
    async ({ drawing_id, action, x, y, z: up, groups }) => {
      const route = `/api/drawings/${drawing_id}/scheme`;
      try {
        if (action !== "set" && [x, y, up, groups].some((v) => v !== undefined)) {
          return fail(new Error(`datums and groups go with action "set", not "${action}"`));
        }
        if (action === "read") {
          const r = await api("GET", route);
          return ok({
            warning: null,
            drawing_id,
            scheme: r?.scheme ?? null,
            not_applied: r?.not_applied ?? null,
            locations: locationsOf(r?.locations),
          });
        }
        const measured = (g: NonNullable<typeof groups>[number]) => {
          if (g.how === "symmetric") {
            if (!g.about) throw new Error(`group "${g.name}" is symmetric: give its about`);
            return { how: "symmetric_about", place: placeOf(g.about) };
          }
          if (g.how === "polar") {
            return {
              how: "polar",
              centre: g.centre === undefined ? "of_members" : { axis: g.centre },
              angle_from: { direction: g.angle_from ?? "x" },
              equally_spaced: true,
            };
          }
          return { how: g.how };
        };
        const r =
          action === "clear"
            ? await api("DELETE", route, undefined, 180_000)
            : await api(
                "PATCH",
                route,
                {
                  scheme: {
                    datums: [x ?? [], y ?? [], up ?? []].map(placeOf),
                    groups: (groups ?? []).map((g) => ({
                      name: g.name,
                      features: g.features,
                      direction: g.along,
                      measured: measured(g),
                    })),
                  },
                },
                180_000,
              );
        const { warning, delta } = deltaReport(r);
        return ok({
          warning,
          drawing_id,
          locations: locationsOf(r?.locations),
          not_applied: r?.not_applied ?? [],
          certificate: r?.certificate ?? null,
          delta,
        });
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_list ───────────────────────────────────────────────────────
  server.tool(
    "drawing_list",
    "LIST EVERY SHEET: its drawing_id, name and paper, how much it carries, and the " +
      "document or part that owns it (its measurements are of that one).",
    {},
    async () => {
      try {
        const r = await api("GET", "/api/drawings");
        const rows: any[] = Array.isArray(r) ? r : [];
        return ok({
          count: rows.length,
          drawings: rows.map((d) => ({
            drawing_id: d?.id,
            name: d?.name ?? null,
            sheet: d?.sheet ?? null,
            views: d?.views ?? null,
            owner: d?.owner ?? null,
          })),
        });
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_get ────────────────────────────────────────────────────────
  server.tool(
    "drawing_get",
    "READ ONE SHEET'S RECORD compactly: name, owner, paper, projection, the title " +
      "block's fields, each view (id, name, kind, scale, position, dimension count, " +
      "hidden lines), and how many hole rows, frames, datums, details and authored " +
      "dimension edits it carries. No polylines (drawing_look draws the sheet, " +
      "drawing_layout_summary places it).",
    { drawing_id: drawingIdArg },
    async ({ drawing_id }) => {
      try {
        const d = await api("GET", `/api/drawings/${drawing_id}`);
        const views: any[] = Array.isArray(d?.views) ? d.views : [];
        return ok({
          drawing_id,
          name: d?.name ?? null,
          owner: d?.owner ?? null,
          sheet_size: d?.sheet_size ?? null,
          orientation: d?.orientation ?? null,
          projection: d?.projection ?? null,
          title_block: d?.title_block ?? null,
          views: views.map((v) => ({
            id: v?.id,
            name: v?.name,
            kind: v?.projection?.kind ?? null,
            scale: v?.scale ?? null,
            position_mm: v?.position_mm ?? null,
            dimensions: Array.isArray(v?.dimensions) ? v.dimensions.length : 0,
            show_hidden: v?.show_hidden ?? null,
          })),
          hole_rows: Array.isArray(d?.hole_sites) ? d.hole_sites.length : 0,
          frames: Array.isArray(d?.fcf_blocks) ? d.fcf_blocks.length : 0,
          datums: Array.isArray(d?.datum_symbols) ? d.datum_symbols.length : 0,
          sections: Array.isArray(d?.sections) ? d.sections.map((s: any) => s?.letter) : [],
          details: Array.isArray(d?.details) ? d.details.length : 0,
          dimension_edits: d?.dimension_edits ? Object.keys(d.dimension_edits).length : 0,
        });
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_delete ─────────────────────────────────────────────────────
  server.tool(
    "drawing_delete",
    "DELETE A WHOLE SHEET (recorded on the timeline). Destructive: needs confirm: true, " +
      "said only when the person asked for the sheet to go.",
    { drawing_id: drawingIdArg, confirm: CONFIRM },
    async ({ drawing_id, confirm }) => {
      if (confirm !== true) {
        return confirmationRequired("drawing_delete", `deletes sheet ${drawing_id}`);
      }
      try {
        const r = await api("DELETE", `/api/drawings/${drawing_id}`);
        return ok({ drawing_id, deleted: r?.success === true });
      } catch (e) {
        return fail(e);
      }
    },
  );

  // ── drawing_rename ─────────────────────────────────────────────────────
  server.tool(
    "drawing_rename",
    "RENAME A SHEET: the title its title block prints. Recorded; answers the delta " +
      "(the title block's text can move findings) and warning.",
    {
      drawing_id: drawingIdArg,
      name: z.string().min(1).describe("the new name"),
    },
    async ({ drawing_id, name }) => {
      try {
        const r = await api("PATCH", `/api/drawings/${drawing_id}/rename`, { name });
        const { warning, delta } = deltaReport(r);
        return ok({ warning, drawing_id, name: r?.name ?? name, delta });
      } catch (e) {
        return fail(e);
      }
    },
  );
}
