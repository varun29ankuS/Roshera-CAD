# Roshera CAD Backend — Development Guide

> **Last verified:** 2026-11-22 (descriptive sections, against the working
> tree; no cargo run). "Build status" was last measured 2026-04-30.
> Hard rules and gate rules are unchanged.
> If you change something, re-verify and update the relevant section. No
> aspirational claims, no historical victory laps, no module-completion
> percentages.

---

## Hard rules

1. **Understand context, intent, and impact before changing anything.** Read
   the call sites, trace the data flow, name the invariant you are touching.
2. **Production-grade only.** No `todo!()`, no `unimplemented!()`, no stub
   functions that always return `Ok(())` / `false` / a default. If a feature
   is not implemented, it must not appear in the public surface.
3. **All stubs must be replaced with production code.** When you find a stub,
   implement it. Do not silently delete a stub from the public API — that
   breaks callers. Implement, then verify with tests.
4. **Never run `cargo build` / `cargo run` / `cargo test` / `cargo bench` on
   your own.** Only run them when explicitly asked to start, restart,
   rebuild, or verify. `cargo check` is permitted for verification when
   the user has just asked to verify a claim.
5. **Never delete files without explicit permission.**
6. **Commits must NOT contain `Co-Authored-By: Claude` or
   `Generated with Claude Code` trailers.**
7. **No local AI runtimes.** API-only providers (Claude, OpenAI). No
   Ollama, Whisper, LLaMA, Candle, or Coqui. The policy is enforced at
   `ai-integration/src/providers/mod.rs`.
8. **Timeline-based history (event-sourced), not a parametric feature
   tree.** See "Timeline architecture" below.
9. **DashMap for concurrent shared state, not HashMap.** This is the
   foundation of parallel AI branch exploration; HashMap silently breaks it.
10. **Never bypass the workspace lint policy** (`unwrap_used = "deny"`,
    `expect_used = "deny"`, `panic = "deny"`). When you legitimately need
    one of these, document the invariant immediately above the call and
    use `#[allow(clippy::expect_used)]` with a `// Reason: …` comment.

---

## Kernel merge gate

**`cargo test --lib` passing is NEVER sufficient evidence for merging a
`geometry-engine` branch.** Three independent bisection investigations
confirmed that every red-introducing commit in history shipped with
`--lib` green while integration test binaries silently went red — and
a full-suite gate run *without* `--no-fail-fast` stopped at the
alphabetically-first red binary, leaving ~130 more binaries unexecuted.

### Required pre-merge steps for any `geometry-engine` branch

1. Run `powershell -File roshera-backend/scripts/red-gate.ps1` from the
   repo root (or `-Scoped <binary,...>` for a quick family check).
2. The script runs `cargo test -p geometry-engine -j 4 --no-fail-fast`,
   compares failures against `geometry-engine/KNOWN_REDS.md`, and exits:
   - **0** — failures match the allowlist exactly (safe to merge)
   - **1** — NEW_RED: a failure not in the allowlist (block the merge)
   - **2** — RATCHET_VIOLATION: an allowlist entry is now passing (remove
     it from `KNOWN_REDS.md` before re-running)
   - **3** — both
3. A new failure that the script surfaces must receive a diagnosis entry
   in `.superpowers/sdd/burndown-diag-<family>.md` naming the breaking
   commit and root cause before a line is added to `KNOWN_REDS.md`.

### KNOWN_REDS.md ratchet

`geometry-engine/KNOWN_REDS.md` is the machine-readable allowlist of
pre-existing red tests. Lines are removed as tests are fixed; they are
**never added without a diagnosis**. The gate enforces this — it exits 2
(RATCHET_VIOLATION) for any allowlist entry that now passes, forcing the
entry to be removed.

The 30 reds of the 2026-07-07 burndown were all fixed; their diagnoses
(`burndown-diag-cf.md`, `-boolean.md`, `-drawing-tess.md`) sit in the
git-ignored `.superpowers/sdd/`. Diagnoses for entries in the file today live
in `geometry-engine/docs/` (see the `KNOWN_REDS.md` header); as of 2026-11-22
it lists two loft tests, diagnosed in `burndown-diag-loft-family.md`.

---

## Disconnection gate

**Fourteen times in this repo a capability has been BUILT, been CORRECT, and
been WIRED TO NOTHING.** `EventCertificate` fields written empty; HIST/PROV
mandatory but empty; a `SIGN` flag with no chunk; `merkle.rs`; intent enforced
then dropped; chunk CRCs never validated on import; header AI-hints promised in
prose only; `establishAcpSession` never called on mount; a `rename_document`
route with zero callers; `twist_angle` never exposed; `create_helical_sweep`
unreachable; `ThreadSpecification` deserialized by nowhere; the mould verb's
recipe that cannot reach the fillet seam; `create_pattern` recording nothing.
Review caught none of them. **Reviewing harder is not the fix.**

### The rule

> **Every new public capability ships with a test asserting a production call
> site exists.** Not "the function is correct" — *"someone in prod calls
> this."* A REST route, an MCP tool, a kernel op, an exported TS function
> driving a UI action: each lands with a test that a route is hit, a tool is
> invoked, a registry entry resolves, or a handler dispatches — not merely that
> the value constructs and checks out.

The only accepted escape is an explicit `// gate: allow-ungated because …`
comment on the declaration, reviewable in the diff.

### The two mechanical halves

The failure class splits, and the split is the whole point:

- **dead-symbol** (3 of 14) — a `pub` item nothing anywhere references.
  Automated by `scripts/disconnection-gate.ps1` against the
  `KNOWN_DISCONNECTED.md` ratchet. Note that rustc's `dead_code` lint does
  **not** cover this: every `pub` item reachable from a **lib** crate's root is
  a live root to rustc, so the lint is structurally silent on it however
  unused. Bin crates (`api-server`, ~234 dead-code warnings per "Build status"
  below — verified 2026-04-30, **not re-measured**) get that coverage free; the
  lib crates — most of this workspace — do not.
- **wiring-shape** (8 of 14) — two independently produced pieces of state
  (claim/artifact, route/consumer, field/registry-entry, type/handler) that
  each compile, each pass a symbol-reachability check, and only disagree at
  runtime. **No static tool catches these.** They are what the rule above is
  for, and what this repo's *ontology drift gate* (`api-server/src/agent_registry.rs`,
  backend tool table vs. `roshera-mcp`'s `BENCH_OF`) catches by asserting two
  independently-maintained surfaces equal — a proven catch:
  `psketch_plane_from_face` was classified MCP-side and never added
  backend-side. Extend that shape rather than reaching for a linter.

### Running it

```
powershell -File roshera-backend/scripts/disconnection-gate.ps1
powershell -File roshera-backend/scripts/disconnection-gate.ps1 -Crates ros-format   # scoped
powershell -File roshera-backend/scripts/disconnection-gate.ps1 -Seed                # print baseline
```

`-Seed` prints **Section B lines only**; paste them below the `SECTION B`
marker, replacing the previous block. **Never redirect `-Seed` over
`KNOWN_DISCONNECTED.md`** — that wipes the ratchet rule, the scope rationale
and all fourteen diagnoses, and the gate then passes clean forever with zero
classified stock. It is a manual pre-merge gate, like `red-gate.ps1`: not in
`ci.yml` (which runs on `ubuntu-latest`).

Pure text analysis — it never invokes cargo, compiles nothing, installs
nothing, so it is unaffected by the disk/toolchain constraints that block
`cargo-udeps` and `ts-prune` today. Exit codes mirror `red-gate.ps1`:

- **0** — disconnected symbols match `KNOWN_DISCONNECTED.md` exactly
- **1** — NEW_DISCONNECTED: a `pub` item with no production consumer, unlisted
- **2** — RATCHET_VIOLATION: a listed entry now has a consumer — delete the line
- **3** — both; **4** — SCAN_REFUSED (the gate will not report all-clear on a
  scan that did not run)

### `KNOWN_DISCONNECTED.md` ratchet

Same rule as `geometry-engine/KNOWN_REDS.md`: lines are **removed** when a
capability gains a real consumer, and **never added without a diagnosis** in
the trailing comment. Burn the baseline down **opportunistically** — when a
branch touches a file with an entry, that entry gets wired or re-justified.
Do not open a sprint to clear it: fixing the stock before shipping the gate is
how review failed fourteen times.

---

## Workspace layout (verified against `roshera-backend/Cargo.toml`)

Twelve crates, resolver = "2":

| Crate              | Responsibility                                           |
|--------------------|----------------------------------------------------------|
| `shared-types`     | `ObjectId`, `Position3D`, common DTOs                    |
| `geometry-math`    | Numerics under the kernel; `geometry_engine::math` re-exports it |
| `geometry-engine`  | B-Rep kernel, primitives, operations, tessellation       |
| `session-manager`  | Multi-user RBAC, session lifecycle                       |
| `timeline-engine`  | Event-sourced design history, branches, replay           |
| `api-server`       | Axum HTTP/WebSocket/SSE server                           |
| `ai-integration`   | Claude + OpenAI-compatible providers; provider dispatch  |
| `export-engine`    | STL, OBJ, STEP (AP242 export + import), ROS              |
| `ros-format`       | Native `.ros` serialization                              |
| `verdict-harness`  | Multi-agent verdict/consensus harness                    |
| `assembly-engine`  | Instances, mates, SE(3) solve, interference              |
| `sim-engine`       | Simulation: set-up checks (rigid-body, loads), meshing and solving through external engines, verdicts (in progress, 2026-11-23) |

Workspace dependencies that matter: `axum 0.8.4` (with `ws`),
`tower-http 0.6` (cors/fs/trace), `dashmap 6.1`, `parking_lot 0.12`,
`rayon 1.8`, `lru 0.16`, `tokio 1.0` (`full`), `uuid 1.0`
(`v4,v5,serde`), `thiserror 2.0`.

Workspace lint policy (enforced by `[workspace.lints.clippy]`):
`unwrap_used = "deny"`, `expect_used = "deny"`, `panic = "deny"`.

`roshera-app/` (frontend) sits outside this workspace.

---

## Architecture

### Star topology

The geometry kernel is the single source of truth. Every other crate
talks to it. AI never builds geometry directly — it translates and
delegates. Export queries the kernel for tessellation. The api-server
orchestrates but contains no geometric logic.

```
                ai-integration ──┐
                                 ▼
       session-manager ─▶  geometry-engine  ◀─ export-engine
                                 ▲
                          api-server (REST/WS/SSE)
                                 ▲
                          shared-types (DTOs)
```

### Timeline, not parametric tree

- Every operation is an immutable event.
- The model is rebuilt by replaying events.
- Branches diverge from a parent at a fork point and carry their own
  events; the main timeline trunk is never mutated by branches.
- Branches are stored in a `DashMap<BranchId, Branch>`, and per-branch
  state in `DashMap<EntityId, Entity>` — this is what enables parallel
  AI exploration without locking.
- `OperationRecorder` (geometry-engine `operations/recorder.rs`) is the
  trait the kernel uses to emit `RecordedOperation`. timeline-engine
  provides the `TimelineRecorder` implementation that bridges sync
  kernel calls to the async timeline via an MPSC channel — the kernel
  is never blocked by recording.

### Backend-driven frontend

The frontend (`roshera-app/`) is a thin display layer over Three.js.
Geometry is computed server-side and tessellated for display. The
backend ships display-ready meshes (vertices, normals, indices); the
frontend does not own a geometry kernel.

---

## AI integration

**Policy: API-only.** Production LLM providers are `ClaudeProvider`
(`ai-integration/src/providers/claude.rs`) and the hosted-API
`universal_endpoint.rs` (OpenAI, Anthropic, Google, HuggingFace, custom
HTTP APIs). When `ANTHROPIC_API_KEY` is
absent, every entry point on `ClaudeProvider` returns
`ProviderError::ProviderUnavailable` — there is no offline fallback, no
keyword parser, no synthetic mock. The api-server gates dispatch on
`ai_configured` and surfaces a 503 to clients when no LLM is registered.

ASR and TTS providers are not yet implemented. The `ASRProvider` and
`TTSProvider` traits exist in `providers/mod.rs`; production
implementations have not been wired. `ProviderManager::asr()` and
`tts(_)` return `ProviderUnavailable` so callers fail loudly.

`MockASRProvider`, `MockLLMProvider`, `MockTTSProvider` exist only when
compiled with `#[cfg(test)]` or `--features mock-providers`. Release
builds without the flag never compile the mock module.

Forbidden dependencies: `candle`, `whisper-rs`, `coqui-tts`, `llama-rs`,
or any other local-inference crate. Do not add them.

---

## Module reality check (verified 2026-11-22)

`geometry-engine/src/math/`: includes `vector3.rs`, `vector2.rs`,
`matrix4.rs`, `quaternion.rs`, `bspline.rs`, `nurbs.rs`,
`trimmed_nurbs.rs`, `surface_intersection.rs`,
`surface_plane_intersection.rs`, `linear_solver.rs`, `tolerance.rs`,
plus tests and benches under `test_math/`. NurbsCurve has been
consolidated (math layer = pure numerical, primitives layer =
trait-object dispatch); see memory entry "NurbsCurve Consolidation
(#13)". The orphaned `bspline_surface.rs` was deleted (1809 LoC
of unused B-Spline/NURBS surface math; production uses
`math::nurbs::NurbsSurface`).

`geometry-engine/src/primitives/`: full B-Rep with `VertexStore`,
`EdgeStore`, `LoopStore`, `FaceStore`, `ShellStore`, `SolidStore`. T-Splines
were removed (1363 LoC + 2 benches deleted); rebuild path documented in
memory entry "T-Splines Deleted (#20)".

`geometry-engine/src/sketch2d/` (25 files): `constraints.rs`,
`constraint_solver.rs`, `sketch_solver.rs`, `sketch.rs`, `sketch_plane.rs`,
`sketch_topology.rs`, `sketch_validation.rs`, `sketch_certificate.rs`,
`profile_contacts.rs`, `dr_plan.rs`, `sketch_ops.rs`, plus 2D primitives.

`geometry-engine/src/operations/`: `boolean.rs`, `intersect.rs`,
`extrude.rs`, `revolve.rs`, `sweep.rs`, `loft.rs`, `nurbs_loft.rs`,
`fillet.rs`, `chamfer.rs`, `offset.rs`, `pattern.rs`, `draft.rs`,
`section.rs`, `transform.rs`, `recorder.rs` and blend/corner helpers (~40
files). Every entry point records to `OperationRecorder` on success.

Other `geometry-engine/src/` modules: `drawing/` (sheets, views, sections,
DETAIL views, certificates), `dfm/` (analyzers + CNC/turning/sheet-metal/
casting/FDM/molding packs), `gdt/`, `assembly/`, `perception/`, `queries/`,
`readable/`, `labels/`, `lens/`, `harness/`, `tessellation/`, `render/`.

`api-server/src/protocol/`: REST, WebSocket, and SSE handlers. The old
`protocol/timeline_handlers.rs` and `protocol/geometry_handlers.rs` files
have been DELETED (verified 2026-06-21 architecture audit) — all WS
timeline/geometry/AI/session/export handling is now inlined in one match
inside `handle_websocket_connection` (`protocol/message_handlers.rs`).
The earlier "~30 orphaned handlers" note is obsolete; the only true WS
orphan today is `send_collaborators_update` (`message_handlers.rs`).

`ai-integration/src/providers/`: `allowlist.rs`, `claude.rs`, `mock.rs`,
`native_factory.rs`, `universal_endpoint.rs`. No `coqui_tts.rs`, no
`whisper.rs`, no `llama.rs`. There is `ai-integration/config/vision.toml`;
there is no `config/ai_providers.yaml`.

---

## Build status (measured 2026-04-30; not re-measured since)

`cargo check --workspace` succeeded in ~45 s on a warm cache. There is
**one** future-incompat note from a transitive dep (`sqlx-postgres v0.8.0`)
and ~234 dead-code warnings in `api-server`, both queued for cleanup.
There are zero compilation errors.

Real workspace manifest is `roshera-backend/Cargo.toml`. There is no
top-level `Roshera-CAD/Cargo.toml`; if you see one re-appear pointing at
`test-minimal-server.rs`, delete it — that file does not exist.

---

## Patterns and conventions

### Error handling

Production code returns `Result<T, E>` with a typed enum error from
`thiserror`. `unwrap()`/`expect()`/`panic!()` are denied workspace-wide.
Allowed escapes:

- **Invariant-guarded** `Option`/`Result`: use `.expect("<one-line invariant>")`
  with the proof immediately above. Mark the call with
  `#[allow(clippy::expect_used)]`.
- **External / user input**: use `.ok_or_else(|| InvalidInput { … })?`.
- **Lock poisoning** (`RwLock`/`Mutex`): `.expect("<component> RwLock poisoned")`.
- **Partial-cmp NaN**: `.unwrap_or(std::cmp::Ordering::Equal)`.
- **`SystemTime::now().duration_since(UNIX_EPOCH)`**: `.unwrap_or_default()`.

### Concurrency

- Shared mutable state is `DashMap`/`Arc<RwLock<…>>`/atomics, never
  `Mutex<HashMap<…>>`.
- Never hold a `RwLock`/`Mutex` guard across `.await`.
- Spatial grid bounds derived from a user-supplied radius **must not**
  use `f64::MAX` as a "search everything" sentinel; that maps to
  `i32::MIN..i32::MAX` and hangs (~1.8e19 iterations). Branch to a
  linear scan over the underlying DashMap instead. See memory entry
  "Bug Class: f64::MAX → i32 grid saturation".

### Tolerances

Use `Tolerance` / `Tolerance2d` consistently. Do not hardcode
`1e-10` / `1e-12` literals at call sites; thread the tolerance from the
caller. `Tolerance::new(distance, angle)`; `.distance()` is the accessor.

### Recording

Every kernel entry point that mutates topology emits a
`RecordedOperation` via `model.record_operation(…)` on success.
Helpers in `topology_builder.rs` factor the boilerplate. Recording is
silent when no recorder is attached. See memory entry
"OperationRecorder Pattern (#40)".

### Tests vs. production

Every inline `#[cfg(test)] mod name { ... }` block is test code (the
source-scanning gates cut each such block, brace-matched, and keep the
production code around it). A `#[cfg(test)]` on a single statement or item,
or on a `mod name;` file declaration, does not start test code — the older
"first `#[cfg(test)]` line" rule hid most of `main.rs` and
`handlers/timeline.rs` from the gates (2026-12-06). Files under `*_tests.rs`, `primitive_tests/`,
`test_math/` directories, and `[dev-dependencies]` consumers are test
code by definition.

### Type pitfalls (memory)

- `Tolerance::new(d, a)` (2 args) vs `Tolerance::from_distance(d)` (1).
- `ParameterRange { start, end }` are fields, not methods.
- `VertexStore::add_or_find(x, y, z, tolerance)` — 4 separate `f64` args.
- Two `NurbsCurve`s: `primitives::curve::NurbsCurve` (impls `Curve`)
  vs `math::nurbs::NurbsCurve` (does not).
- `SurfacePoint.k1` / `.k2` are principal curvatures; there is no
  `max_curvature` field.

---

## Performance targets (internal regression budget — not vendor comparisons)

| Operation                       | Budget       |
|---------------------------------|--------------|
| Boolean Union (1k faces)        | < 100 ms     |
| Boolean Intersect (1k faces)    | < 150 ms     |
| NURBS Surface Eval (1M pts)     | < 25 ms      |
| B-Spline Curve Eval (1M pts)    | < 10 ms      |
| Tessellation (1M triangles)     | < 250 ms     |
| Memory per 1M vertices          | < 192 MB     |

These are **internal targets** to catch regressions, not benchmarks
against any third-party kernel. Do not publish comparative claims.
Benchmark sources live in `geometry-engine/benches/` and
`ai-integration/benches/`. Mocks in benches are gated behind
`required-features = ["mock-providers"]`.

---

## Documentation

The index of every Markdown doc in the repo, with its purpose, is
`docs/README.md`. Backend references:

- `roshera-backend/api-server/src/protocol/README.md` — protocol surface
- `roshera-backend/timeline-engine/README.md`
- `roshera-backend/api-server/src/VIEWPORT_BRIDGE.md` — viewport bridge
- `roshera-backend/geometry-engine/PERFORMANCE_METRICS.md` — 2026-05-13
  tessellation timings; its math rows disagree with the README's
- `roshera-backend/geometry-engine/src/primitives/PRIMITIVES_MODULE_GUIDE.md`
- `roshera-backend/geometry-engine/src/primitives/primitive_tests/EVIL_EDGE_CASES.md`

Measured performance lives in the root `README.md` (Performance section)
and `geometry-engine/benches/`. `BENCHMARKS.md`, `KERNEL_AUDIT_2026-04-19.md`
and `KERNEL_IMPROVEMENT_PLAN.md` are not in the repo. Anything else at the
repo root that pre-dates April 2026 should be assumed deleted; if it
re-appears, treat it as stale and verify before citing.

---

## References (academic)

1. Piegl & Tiller. *The NURBS Book* (2nd ed.), Springer, 1997.
2. Farin. *Curves and Surfaces for CAGD* (5th ed.), Morgan Kaufmann, 2002.
3. Patrikalakis & Maekawa. *Shape Interrogation for Computer-Aided Design and Manufacturing*, Springer, 2002.
4. Hoffmann. *Geometric and Solid Modeling*, Morgan Kaufmann, 1989.
5. Mäntylä. *An Introduction to Solid Modeling*, Computer Science Press, 1988.
6. de Boor. *A Practical Guide to Splines*, Springer, 1978.
7. ISO 10303-42:2022 — STEP geometric and topological representation.
8. IEEE 754-2019 — Floating-Point Arithmetic.
