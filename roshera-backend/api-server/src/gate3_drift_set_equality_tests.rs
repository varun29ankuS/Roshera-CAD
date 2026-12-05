//! Item 6 (audit S8, 2026-08-15). The ONE check pinning `gates.ts`'s
//! `BASE_REFS` and the Rust unsound-base call sites together used to be
//! five hardcoded substring lookups in `unsound_base_gate_tests.rs` — pure
//! PRESENCE, unable to fail when the Rust side drops a route, when TS adds
//! a key with no Rust counterpart, or when the two surfaces simply
//! diverge. Measured at audit time, in both directions:
//!   - TS `BASE_REFS` had 8 keys the Rust side lacked exact-name matches
//!     for in places (`boolean_many`, `drill_pattern`, `make_drawing`);
//!   - Rust had 5 `refuse_unsound_base` call sites (`mirror`,
//!     `pattern/linear`, `pattern/circular`, `face/extrude`,
//!     `sketch/extrude_cut`) with no TS key at all.
//!
//! This module derives BOTH sets from the live source text of the files
//! that actually define them (never hardcoded twice — a second hand-synced
//! list would rot exactly like the check it replaces) and asserts SET
//! EQUALITY modulo an explicit, commented exemption list, checked in BOTH
//! directions: every measured divergence must be an exemption, and every
//! exemption must still correspond to a real, measured divergence (a
//! ratchet — an exemption whose gap has closed must be deleted, the same
//! discipline `geometry-engine/KNOWN_REDS.md` enforces).
//!
//! ## What "the same operation" means across the two languages
//!
//! The two sides do not always use the same token for the same route: the
//! MCP tool is named `fillet_edges`, the REST operation label passed to
//! `refuse_unsound_base` is `"fillet"`. `canonical()` maps the four known
//! naming differences onto one shape before comparing; everything else is
//! compared verbatim.

#![cfg(test)]

use regex::Regex;
use std::collections::BTreeSet;
use std::path::PathBuf;

fn repo_file(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "{} must be readable (this test exists to keep gates.ts and the \
             Rust unsound-base call sites in step; if the file moved, \
             re-point it rather than deleting the check): {e}",
            path.display()
        )
    })
}

/// Every `BASE_REFS` key in `gates.ts`, read from the object's own source
/// text. Brace-counted rather than regex-matched end-to-end: the object's
/// values are multi-line arrow functions that themselves contain further
/// `{...}` literals (e.g. `boolean: (a) => [{ uuid: a?.object_a }, ...]`),
/// so a naive "find the closing brace" would stop at the first nested one.
fn ts_base_refs_keys(src: &str) -> BTreeSet<String> {
    let start = src
        .find("const BASE_REFS")
        .expect("gates.ts must still declare BASE_REFS — this test's whole premise");
    let after = &src[start..];
    // NOT the first '{' after the declaration — `BASE_REFS`'s TYPE
    // annotation (`Record<string, (args: any) => Array<{ uuid?: string; ...
    // }>>`) contains its own `{...}` before the object literal even starts.
    // The assignment operator `= {` is what actually opens the object.
    let assign = after
        .find("= {")
        .expect("BASE_REFS declaration must assign an object literal (`= {`)");
    let obj_start = start + assign + "= {".len();
    let bytes = src.as_bytes();
    let mut depth: i32 = 1;
    let mut i = obj_start;
    while i < bytes.len() && depth > 0 {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    let obj_end = i - 1; // index of the matching closing '}'
    let block = &src[obj_start..obj_end];
    // Only a top-level `key: (a) => ...` line counts — a nested arrow like
    // `(uuid: string) => ({ uuid })` inside export_part's body never starts
    // a line at column 0-of-indentation with `word: (a) =>`, so it cannot
    // false-positive here.
    let re = Regex::new(r"(?m)^\s*(\w+):\s*\(a\)\s*=>").expect("static regex");
    re.captures_iter(block).map(|c| c[1].to_string()).collect()
}

/// Every distinct operation string passed as the 3rd positional argument to
/// `refuse_unsound_base(model_handle, payload, "OPERATION", bases)`.
/// `(?s)` so a multi-line call (`sketch.rs`'s `crate::refuse_unsound_base`
/// spans several lines) still matches; `[^,]+` cannot itself consume a
/// comma, so — even under dotall — it cannot walk past the argument
/// boundary into the next one. Verified against the function's own
/// DEFINITION (`pub(crate) async fn refuse_unsound_base(model_handle: &Arc<
/// ...>, payload: &serde_json::Value, operation: &str, ...)`): the 3rd
/// parameter there is `operation: &str`, not a quoted literal, so the
/// required `\s*"` after the 2nd comma never matches the definition site.
fn rust_refuse_unsound_base_operations(src: &str) -> BTreeSet<String> {
    let re = Regex::new(r#"(?s)refuse_unsound_base\(\s*[^,]+,\s*[^,]+,\s*"([^"]+)""#)
        .expect("static regex");
    re.captures_iter(src).map(|c| c[1].to_string()).collect()
}

/// Every distinct operation string passed as the 1st argument to a DIRECT
/// `ApiError::unsound_base("OPERATION", solid_id, verdict)` construction —
/// item 8's shape in `export.rs`, which cannot go through the shared
/// `refuse_unsound_base` helper (that helper takes a WRITE lock and
/// RECOMPUTES via `certify_solid`; `export_mesh` already holds a READ guard
/// and must read the non-recomputing `soundness_reading`, so calling it
/// would both deadlock and re-launder the very verdict this gate exists to
/// catch). The helper's OWN internal call, `error_catalog::ApiError::
/// unsound_base(operation, solid_id, VERDICT_UNSOUND)` (`main.rs`), passes
/// a `&str` VARIABLE as the first argument, not a quoted literal, so it
/// cannot double-count against `rust_refuse_unsound_base_operations` above
/// — verified: the required `\s*"` immediately after `unsound_base(` never
/// matches an identifier.
fn rust_direct_unsound_base_operations(src: &str) -> BTreeSet<String> {
    let re = Regex::new(r#"(?s)ApiError::unsound_base\(\s*"([^"]+)""#).expect("static regex");
    re.captures_iter(src).map(|c| c[1].to_string()).collect()
}

/// Every distinct operation string passed as the 2nd argument to a call of
/// `drawing_mgr::refuse_unsound_solid(model_handle, "OPERATION", ...)` —
/// concern A's (2026-08-15 closeout) sheet-surface twin of `refuse_unsound_
/// base`, added to close the `make_drawing` gap this module's own exemption
/// list used to carry as "GENUINE, STILL-OPEN". It cannot go through
/// `refuse_unsound_base` itself for the same reason `export.rs`'s item-8
/// fix cannot (see `rust_direct_unsound_base_operations`'s doc): several
/// call sites already hold a read guard on the same `model_handle`, and the
/// helper reads the non-recomputing `soundness_reading` rather than
/// `certify_solid`. The function's OWN internal call,
/// `ApiError::unsound_base(operation, solid_id, crate::VERDICT_UNSOUND)`,
/// passes a `&str` VARIABLE, not a quoted literal — verified: the required
/// `\s*"` immediately after `unsound_base(` never matches an identifier —
/// so it cannot double-count against `rust_direct_unsound_base_operations`
/// (which scans a disjoint file list) or against itself.
fn rust_drawing_solid_gate_operations(src: &str) -> BTreeSet<String> {
    let re =
        Regex::new(r#"(?s)refuse_unsound_solid\(\s*[^,]+,\s*"([^"]+)""#).expect("static regex");
    re.captures_iter(src).map(|c| c[1].to_string()).collect()
}

/// Canonicalise a name so a deliberate, known naming difference between the
/// two languages does not read as a false divergence. Only the pairs
/// actually known to differ are listed; anything else passes through
/// unchanged.
fn canonical(name: &str) -> &str {
    match name {
        "fillet_edges" => "fillet",
        "chamfer_edges" => "chamfer",
        "export_part" => "export",
        other => other,
    }
}

/// The comparison changed direction on 2026-12-04 (MCP plumbing slice). It
/// used to demand that the client pre-flight (`gates.ts` `BASE_REFS`) mirror
/// every server gate, so each base-taking call built a whole scene snapshot
/// to read a verdict the server was about to enforce anyway. Now the SERVER
/// is the gate: every base-taking MCP tool relies on the server's typed
/// refusal, and a client pre-flight survives only where the server's gate is
/// missing or weaker, with that reason written down here. When the server
/// closes a gap, the pre-flight must go (the ratchet below).
#[tokio::test]
async fn the_server_gates_every_base_and_the_client_preflights_only_its_gaps() {
    let gates_ts = repo_file("../../roshera-mcp/src/gates.ts");
    let main_rs = repo_file("src/main.rs");
    let sketch_rs = repo_file("src/sketch.rs");
    let export_rs = repo_file("src/handlers/export.rs");
    let drawing_mgr_rs = repo_file("src/drawing_mgr.rs");

    let mut rust_ops = rust_refuse_unsound_base_operations(&main_rs);
    rust_ops.extend(rust_refuse_unsound_base_operations(&sketch_rs));
    rust_ops.extend(rust_direct_unsound_base_operations(&main_rs));
    rust_ops.extend(rust_direct_unsound_base_operations(&sketch_rs));
    rust_ops.extend(rust_direct_unsound_base_operations(&export_rs));
    rust_ops.extend(rust_drawing_solid_gate_operations(&drawing_mgr_rs));
    assert!(
        rust_ops.len() >= 5,
        "sanity: only {} Rust operation name(s) found ({:?}) — the regex \
         likely stopped matching, which would make every assertion below \
         pass VACUOUSLY",
        rust_ops.len(),
        rust_ops
    );
    let rust_canonical: BTreeSet<&str> = rust_ops.iter().map(|k| canonical(k)).collect();

    // The client pre-flights deleted on 2026-12-04 are safe only because the
    // server refuses each of these itself. `boolean_many` is a composition of
    // per-step `boolean` calls, so it is covered by "boolean".
    for op in [
        "boolean",
        "shell",
        "transform",
        "fillet",
        "chamfer",
        "export",
    ] {
        assert!(
            rust_canonical.contains(op),
            "the server no longer refuses an unsound base for {op:?} (found \
             {rust_canonical:?}), and the MCP client no longer pre-flights it \
             either — an unsound base would now pass both"
        );
    }

    // The pre-flights that remain, each because the server's gate is missing
    // or weaker than the client's.
    let client_preflights: &[(&str, &str)] = &[
        (
            "drill_pattern",
            "an MCP composition: it creates the bore cylinders, then cuts them \
             one boolean at a time, so the server's per-boolean refusal arrives \
             after work was already done. The client pre-flight stays until the \
             server refuses drill_pattern before any bore is created.",
        ),
        (
            "make_drawing",
            "drawing_mgr::refuse_unsound_solid reads the RECORDED verdict; the \
             client pre-flight reads the live one. It stays until the sheet \
             route reads the live verdict.",
        ),
    ];
    let expected: BTreeSet<&str> = client_preflights.iter().map(|(n, _)| *n).collect();
    let ts_keys = ts_base_refs_keys(&gates_ts);
    let actual: BTreeSet<&str> = ts_keys.iter().map(|k| canonical(k)).collect();
    assert_eq!(
        actual, expected,
        "gates.ts::BASE_REFS must hold exactly the documented client \
         pre-flights. A new key duplicates a server gate (delete it) or covers \
         a server gap (document it here); a missing key is a gap no longer \
         pre-flighted (restore it, or close the server gap and delete its entry)"
    );

    // Ratchet: once the server gates drill_pattern under that name, the client
    // pre-flight is a duplicate and must be deleted with its entry above.
    assert!(
        !rust_canonical.contains("drill_pattern"),
        "the server now gates drill_pattern itself — delete its BASE_REFS key \
         in gates.ts and its client_preflights entry here"
    );
}
