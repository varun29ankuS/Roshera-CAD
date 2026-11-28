/**
 * cad_program OUTPUT->INPUT CHAINING, the rule itself (moved here from
 * cad_program.ts, 2026-11-28, unchanged). A string arg that is EXACTLY
 * `$N.<dot.path>` or `$prev.<dot.path>` resolves to that field of an earlier
 * op's parsed JSON result; `$$` escapes a literal leading `$`. See
 * cad_program.ts for the honesty contract around it.
 *
 * NO IMPORTS, on purpose: roshera-app's deterministic concept build
 * (roshera-app/src/lib/concept-run.ts) loads this source file directly, and a
 * file both packages load can import neither way (Node16 '.js' here, '.ts'
 * there). test/concept_program.test.mjs pins it.
 */

/** Strict whole-string placeholder: `$prev.<path>` or `$<index>.<path>`. */
export const PLACEHOLDER_RE = /^\$(\d+|prev)\.([A-Za-z0-9_][A-Za-z0-9_.]*)$/;

export interface PlaceholderRef {
  /** The verbatim placeholder string, for error messages. */
  token: string;
  /** Referenced op index, or "prev" (resolved to i-1 at execution). */
  target: number | "prev";
}

/** Collect every placeholder string anywhere in a raw args value. */
export function collectPlaceholders(v: unknown, out: PlaceholderRef[]): void {
  if (typeof v === "string") {
    const m = PLACEHOLDER_RE.exec(v);
    if (m) out.push({ token: v, target: m[1] === "prev" ? "prev" : Number(m[1]) });
    return;
  }
  if (Array.isArray(v)) {
    for (const x of v) collectPlaceholders(x, out);
    return;
  }
  if (v && typeof v === "object") {
    for (const x of Object.values(v)) collectPlaceholders(x, out);
  }
}

/** Thrown by substitutePlaceholders when a reference cannot be resolved. */
export class ChainResolutionError extends Error {}

/**
 * Deep-copy `v` with every placeholder string replaced by the referenced
 * field of an earlier op's result and every `$$`-prefixed string unescaped.
 * `results[t]` is op t's parsed JSON result (null when it returned no JSON).
 * Throws ChainResolutionError with an exact, actionable message on any miss.
 * With no placeholders present (results ignored) this is a pure unescape
 * pass, which is how phase 1 applies the `$$` rule uniformly.
 */
export function substitutePlaceholders(
  v: unknown,
  opIndex: number,
  results: (unknown | null)[],
): unknown {
  if (typeof v === "string") {
    if (v.startsWith("$$")) return v.slice(1); // escaped literal `$…`
    const m = PLACEHOLDER_RE.exec(v);
    if (!m) return v;
    const target = m[1] === "prev" ? opIndex - 1 : Number(m[1]);
    let cur: unknown = results[target];
    if (cur === null || cur === undefined) {
      throw new ChainResolutionError(
        `${v}: op ${target} returned no JSON object to chain from`,
      );
    }
    for (const key of m[2].split(".")) {
      if (cur === null || typeof cur !== "object" || !(key in (cur as object))) {
        const keys =
          cur !== null && typeof cur === "object"
            ? Object.keys(cur as object)
            : [];
        throw new ChainResolutionError(
          `${v}: op ${target}'s result has no '${key}'` +
            (keys.length ? ` (available: ${keys.join(", ")})` : ""),
        );
      }
      cur = (cur as Record<string, unknown>)[key];
    }
    return cur;
  }
  if (Array.isArray(v)) {
    return v.map((x) => substitutePlaceholders(x, opIndex, results));
  }
  if (v && typeof v === "object") {
    const out: Record<string, unknown> = {};
    for (const [k, x] of Object.entries(v)) {
      out[k] = substitutePlaceholders(x, opIndex, results);
    }
    return out;
  }
  return v;
}
