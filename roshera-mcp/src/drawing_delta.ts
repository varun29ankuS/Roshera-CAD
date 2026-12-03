/**
 * What a sheet edit did, as the agent reads it (drawing tools slice 1).
 *
 * Every mutating drawing route answers `delta` -- the certificate before ->
 * after (sound, complete, counts), the dimensions newly left off by id, the
 * issues added and removed by id, every composition number before -> after
 * (api-server drawing_composition.rs) -- and a top-level `warning` when the
 * edit made a complete sheet incomplete or a sound one unsound. The 11-30
 * composition test found set_sheet answering "no new layout issues" while it
 * quietly left a dimension off; every drawing tool that changes a sheet now
 * renders the route's own delta through this one function, so no tool can
 * drop the warning.
 */

/** How many added issues the text lists (all ride structuredContent). */
const SHOWN_ADDED = 8;

const num = (v: unknown) => (typeof v === "number" ? +v.toFixed(3) : v ?? null);
const arrow = (pair: unknown) =>
  Array.isArray(pair) && pair.length === 2 ? `${num(pair[0])} -> ${num(pair[1])}` : null;

export interface DeltaReport {
  /** The route's warning, verbatim; null when the edit lost nothing. */
  warning: string | null;
  /** The delta, compact; null when the route sent none. */
  delta: Record<string, unknown> | null;
}

/**
 * The route's `delta` and `warning`, compact: the certificate's verdicts as
 * "before -> after" with only the counts that changed, the dimensions newly
 * left off and the issues added as lines (id first), the ids resolved, and
 * the score numbers that changed (grade and fill always).
 */
export function deltaReport(r: any): DeltaReport {
  const warning = typeof r?.warning === "string" && r.warning.trim() ? r.warning : null;
  const d = r?.delta;
  if (!d || typeof d !== "object") return { warning, delta: null };
  if (d.unavailable) return { warning, delta: { unavailable: d.reason ?? true } };

  const c = d.certificate;
  let certificate: Record<string, unknown>;
  if (c && typeof c === "object") {
    const counts: Record<string, string> = {};
    for (const [k, v] of Object.entries(c.counts ?? {})) {
      if (Array.isArray(v) && v[0] !== v[1]) counts[k] = `${v[0]} -> ${v[1]}`;
    }
    certificate = { sound: arrow(c.sound), complete: arrow(c.complete), counts_changed: counts };
  } else {
    certificate = { unavailable: d.certificate_unavailable ?? "not read" };
  }

  const score: Record<string, string | null> = {};
  for (const [k, v] of Object.entries(d.score ?? {})) {
    if (Array.isArray(v) && (v[0] !== v[1] || k === "grade" || k === "fill")) score[k] = arrow(v);
  }

  const added: any[] = Array.isArray(d.issues_added) ? d.issues_added : [];
  const addedCount = typeof d.issues_added_count === "number" ? d.issues_added_count : added.length;
  const unplaced: any[] = Array.isArray(d.newly_unplaced) ? d.newly_unplaced : [];
  return {
    warning,
    delta: {
      certificate,
      newly_unplaced: unplaced.map(
        (u) => `${u?.id} '${u?.label}' (${u?.kind} on ${u?.view}): ${u?.reason}`,
      ),
      issues_added: added.slice(0, SHOWN_ADDED).map((i) => {
        const fix = Array.isArray(i?.fix) && i.fix.length > 0 ? ` [fix: ${i.fix.join(", ")}]` : "";
        return `${i?.id} ${i?.severity === "error" ? "ERROR" : "warn"} ${i?.kind} in ${i?.space ?? "the sheet"}: ${i?.message}${fix}`;
      }),
      issues_added_more: Math.max(0, addedCount - Math.min(added.length, SHOWN_ADDED)),
      issues_removed: Array.isArray(d.issues_removed) ? d.issues_removed : [],
      score,
      ...(d.composition_unavailable ? { composition_unavailable: d.composition_unavailable } : {}),
    },
  };
}
