//! Ground-truth provenance + validity for solids — the kernel's own account of
//! WHAT it made and WHETHER it is real, so an agent cannot misrepresent a
//! placeholder primitive as a designed surface (or a broken solid as finished).
//!
//! The root defect this closes: to the kernel, a hand-designed lofted surface
//! and a `Box` dropped in as a stand-in are indistinguishable objects. Here the
//! kernel records, as first-class data, the operation that created each solid
//! (classified primitive-vs-designed) and computes — never accepts from the
//! caller — a validity certificate. The agent's honesty becomes structural: the
//! kernel can answer "what did you actually make, and which parts are real?"
//! without consulting the LLM.

use crate::math::{Matrix4, Point3, Vector3};
use crate::primitives::persistent_id::PrimitiveKind;
use crate::primitives::solid::SolidId;

/// How a solid came to exist — the kernel's faithful classification. A bare
/// `Primitive` is honestly flagged as a stand-in, not a designed feature; the
/// designed variants record a real modelling operation.
#[derive(Debug, Clone, PartialEq)]
pub enum OperationKind {
    /// A bare primitive (box / cylinder / sphere / cone / torus). The honest
    /// "this is a stand-in, not a designed surface" signal.
    Primitive(PrimitiveKind),
    Extrude,
    Revolve,
    Loft,
    /// A freeform NURBS-skinned loft (`operations::nurbs_loft`).
    NurbsLoft,
    /// A block under a spline of heights (`operations::height_field`).
    HeightField,
    Sweep,
    Boolean,
    Fillet,
    Chamfer,
    Shell,
    Transform,
    /// Read from an exchange file (`"step"`, `"ros"`, …), not modelled in this
    /// kernel. Neither a primitive stand-in nor a feature Roshera designed: the
    /// geometry is someone else's, so `is_designed()` is false and the label
    /// says where it came from (`imported:step`).
    Imported(String),
    /// Created by an operation not yet wired to record provenance — honestly
    /// "unknown", never silently assumed designed.
    Other(String),
}

impl OperationKind {
    /// True for solids that are a genuine designed feature (not a bare primitive
    /// stand-in and not an unrecorded op).
    pub fn is_designed(&self) -> bool {
        matches!(
            self,
            OperationKind::Extrude
                | OperationKind::Revolve
                | OperationKind::Loft
                | OperationKind::NurbsLoft
                | OperationKind::HeightField
                | OperationKind::Sweep
                | OperationKind::Boolean
                | OperationKind::Fillet
                | OperationKind::Chamfer
                | OperationKind::Shell
        )
    }

    pub fn is_primitive(&self) -> bool {
        matches!(self, OperationKind::Primitive(_))
    }

    /// Short human/agent-facing label.
    pub fn label(&self) -> String {
        match self {
            OperationKind::Primitive(k) => format!("primitive:{k:?}"),
            OperationKind::Extrude => "extrude".into(),
            OperationKind::Revolve => "revolve".into(),
            OperationKind::Loft => "loft".into(),
            OperationKind::NurbsLoft => "nurbs_loft".into(),
            OperationKind::HeightField => "height_field".into(),
            OperationKind::Sweep => "sweep".into(),
            OperationKind::Boolean => "boolean".into(),
            OperationKind::Fillet => "fillet".into(),
            OperationKind::Chamfer => "chamfer".into(),
            OperationKind::Shell => "shell".into(),
            OperationKind::Transform => "transform".into(),
            OperationKind::Imported(format) => format!("imported:{format}"),
            OperationKind::Other(s) => format!("other:{s}"),
        }
    }
}

/// Where an imported solid sits in its source file's product structure: the
/// assemblies above it (top first), the part it is a use of, and which use.
/// What a model browser needs to draw the real assembly tree instead of a
/// flat list of bodies. Recorded by the STEP importer for every solid an
/// assembly placed; absent for solids that belong to no assembly.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AssemblyOccurrence {
    /// The file the assembly came from (the import's source label).
    pub source: String,
    /// Assembly names from the top assembly down to this solid's direct
    /// parent. Empty for a part placed at the top level.
    pub path: Vec<String>,
    /// The part (STEP `PRODUCT`) this solid is a use of.
    pub part: String,
    /// This use's own name (the occurrence's name, e.g. `Bolt:3`), when the
    /// file gives one.
    pub occurrence: Option<String>,
}

/// Provenance attached to a solid: the operation that created it and the input
/// solids it consumed (empty for primitives / fresh creations).
#[derive(Debug, Clone, PartialEq)]
pub struct SolidProvenance {
    pub created_by: OperationKind,
    pub inputs: Vec<SolidId>,
}

impl SolidProvenance {
    pub fn new(created_by: OperationKind, inputs: Vec<SolidId>) -> Self {
        Self { created_by, inputs }
    }
}

/// The construction geometry a solid was built FROM — the source sketch's
/// plane frame plus the world-space points that bound the drawn profile.
///
/// This is the kernel-side anchor of the solid↔sketch link. A
/// sketch-derived solid (extrude / revolve-from-sketch) records the plane
/// origin and the lifted profile points here so the kernel can (a) carry
/// the construction geometry through a [`crate::operations::transform`]
/// in lock-step with the solid (FIX 1 — sketch and solid never diverge),
/// and (b) certify that the two are still co-located (FIX 2 — a stale /
/// orphaned sketch is flagged honestly).
///
/// Solids with no source sketch (bare primitives, revolve / loft with no
/// recorded profile, NURBS skins) simply have no entry, and the
/// consistency check reports [`ConstructionConsistency::NotApplicable`].
#[derive(Debug, Clone, PartialEq)]
pub struct ConstructionGeometry {
    /// World-space origin of the source sketch plane (the lift of plane
    /// (0, 0)). For a revolved part this is the axis origin.
    pub plane_origin: Point3,
    /// World-space points of the drawn profile (the lifted sketch loop
    /// vertices). Used to derive the construction bbox for the
    /// co-location check; never empty for a recorded sketch.
    pub profile_points: Vec<Point3>,
    /// For a SOLID OF REVOLUTION: the world-space unit revolution axis the
    /// meridian was lifted onto (`profile_points` lie in the
    /// `(plane_origin, axis, ê1)` half-plane). `None` for a sketch-derived
    /// solid (extrude / revolve-from-sketch), where there is no single axis to
    /// record. Stored so the `(r, z)` meridian is recoverable EXACTLY for ANY
    /// axis (no heuristic) — the inverse lift needs the axis direction, which a
    /// planar point set alone cannot disambiguate from the radial reference.
    pub revolution_axis: Option<Vector3>,
}

impl ConstructionGeometry {
    pub fn new(plane_origin: Point3, profile_points: Vec<Point3>) -> Self {
        Self {
            plane_origin,
            profile_points,
            revolution_axis: None,
        }
    }

    /// Construct revolved-part construction geometry, recording the world-space
    /// revolution axis (origin + unit direction) so the `(r, z)` meridian can be
    /// recovered exactly. The axis direction is normalised by the caller.
    pub fn revolution(axis_origin: Point3, axis: Vector3, profile_points: Vec<Point3>) -> Self {
        Self {
            plane_origin: axis_origin,
            profile_points,
            revolution_axis: Some(axis),
        }
    }

    /// Apply an affine transform to every stored point (FIX 1). Keeps the
    /// construction geometry rigidly attached to the solid it built so a
    /// `transform_solid` can never leave the sketch behind. The revolution axis
    /// is a DIRECTION, so it is rotated/scaled by the transform's linear part
    /// (no translation) and re-normalised; a degenerate (zero) result drops it.
    pub fn transformed(&self, m: &Matrix4) -> Self {
        Self {
            plane_origin: m.transform_point(&self.plane_origin),
            profile_points: self
                .profile_points
                .iter()
                .map(|p| m.transform_point(p))
                .collect(),
            revolution_axis: self
                .revolution_axis
                .and_then(|a| m.transform_vector(&a).normalize().ok()),
        }
    }

    /// Axis-aligned world bbox of the construction geometry (plane origin
    /// + every profile point). `None` only if there are no points at all.
    pub fn world_bbox(&self) -> Option<crate::math::BBox> {
        let mut pts = Vec::with_capacity(self.profile_points.len() + 1);
        pts.push(self.plane_origin);
        pts.extend_from_slice(&self.profile_points);
        crate::math::BBox::from_points(&pts)
    }
}

/// Tri-state verdict on whether a solid's linked construction geometry is
/// consistent with the solid itself (FIX 2). Tri-state so the certificate
/// is HONEST: it distinguishes "checked and good" from "checked and bad"
/// from "nothing to check".
///
/// * `Consistent` — the construction geometry exists and is co-located
///   with the solid (sketch bbox lies within the solid's bbox, expanded
///   by a tolerance band).
/// * `Inconsistent` — the construction geometry exists but has drifted
///   away from the solid (an orphaned sketch left behind by a transform).
///   Folds into `is_sound() == false`.
/// * `NotApplicable` — no construction geometry is linked (bare
///   primitive, revolve / loft / NURBS with no recorded profile). MUST
///   NOT affect soundness — a primitive solid stays sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstructionConsistency {
    Consistent,
    Inconsistent,
    NotApplicable,
}

impl ConstructionConsistency {
    /// Short agent-facing label.
    pub fn label(&self) -> &'static str {
        match self {
            ConstructionConsistency::Consistent => "consistent",
            ConstructionConsistency::Inconsistent => "inconsistent",
            ConstructionConsistency::NotApplicable => "not_applicable",
        }
    }

    /// True when this verdict does NOT block soundness — i.e. anything but
    /// `Inconsistent`. `NotApplicable` is sound by construction so
    /// sketch-less solids never regress.
    pub fn is_sound(&self) -> bool {
        !matches!(self, ConstructionConsistency::Inconsistent)
    }
}

/// Tri-state verdict on whether a part's LABELS are all still consistent with
/// the geometry (D4). Computed by re-verifying every label's assertion (the
/// selector still resolves to the SAME entity, or the entity still matches the
/// captured fingerprint).
///
/// * `Consistent` — every label's assertion still holds.
/// * `Inconsistent` — at least one label is STALE (its selector now finds
///   nothing / a different entity, or no live entity matches its fingerprint).
///   Per D4 this is an ANNOTATION defect, NOT a geometric one: it does NOT
///   force `is_sound() == false` — it is its own honest flag.
/// * `NotApplicable` — the part has no labels (nothing to check).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelsConsistency {
    Consistent,
    Inconsistent,
    NotApplicable,
}

impl LabelsConsistency {
    /// Short agent-facing label.
    pub fn label(&self) -> &'static str {
        match self {
            LabelsConsistency::Consistent => "consistent",
            LabelsConsistency::Inconsistent => "inconsistent",
            LabelsConsistency::NotApplicable => "not_applicable",
        }
    }
}

/// Tri-state verdict from the dual-eye reconcile's render-free cross-check
/// (Truth↔Semantic): are all recognized features backed by live faces?
/// `NotApplicable` when the solid has no recognizable features — sound by
/// construction, so featureless primitives never regress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EyesConsistency {
    Consistent,
    Inconsistent,
    NotApplicable,
}

impl EyesConsistency {
    pub fn label(&self) -> &'static str {
        match self {
            EyesConsistency::Consistent => "consistent",
            EyesConsistency::Inconsistent => "inconsistent",
            EyesConsistency::NotApplicable => "not_applicable",
        }
    }
    /// Anything but `Inconsistent` is sound.
    pub fn is_sound(&self) -> bool {
        !matches!(self, EyesConsistency::Inconsistent)
    }
}

/// Per-face display-tessellation defect — lets an agent point at exactly which
/// face renders wrong, without rendering a pixel. Returned as the single worst
/// face inside [`TessellationQuality`].
#[derive(Debug, Clone, PartialEq)]
pub struct TessFaceDefect {
    /// The offending face id (matches the kernel `FaceId` / the per-triangle
    /// `face_map` the frontend uses for picking).
    pub face_id: u64,
    /// Triangles tessellated for this face.
    pub triangles: usize,
    /// Zero-area facets on this face.
    pub degenerate_triangles: usize,
    /// Fraction of this face's facets whose winding normal agrees with the
    /// stored (analytic-intent) vertex normals. `1.0` = clean; an inner-bore
    /// scribble drops well below.
    pub normal_agreement: f64,
    /// Fraction of this face's facets whose winding normal sits in the same
    /// hemisphere as the TRUE surface normal at the facet centroid. This is the
    /// ground-truth check: a scribble whose stored normals are wrong-but-self-
    /// consistent scores `1.0` on `normal_agreement` yet drops here.
    pub analytic_normal_agreement: f64,
    /// Facets on this face whose winding normal points away from the true
    /// surface normal. One is enough to fail the check, so one is enough to
    /// name the face.
    pub off_surface_facets: usize,
}

/// Display-tessellation quality — the render-mesh analogue of B-Rep soundness.
///
/// A solid can be a valid, watertight, manifold B-Rep yet tessellate to a
/// degenerate / inverted-normal mesh (the inner-bore "scribble" class): the mesh
/// still closes and every edge borders two faces, so the *topological* checks
/// ([`ValidityCertificate::watertight`] / [`manifold`](ValidityCertificate::manifold))
/// all pass — but the facets are zero-area slivers or face the wrong way and the
/// part renders as garbage. This dimension is the missing invariant: the kernel
/// must not certify a solid "sound" while its display mesh is broken.
///
/// The verdict compares each facet's winding normal to its stored vertex normals
/// (the analytic normal the tessellator *intended*), so a mis-oriented face is
/// caught against ground truth, not merely against its neighbours.
#[derive(Debug, Clone, PartialEq)]
pub struct TessellationQuality {
    /// Total triangles in the certification mesh.
    pub triangles: usize,
    /// Zero-area facets (coincident or collinear vertices).
    pub degenerate_triangles: usize,
    /// Fraction of non-degenerate facets whose winding normal agrees with their
    /// stored vertex normals. `1.0` = every facet shaded the way its geometry
    /// faces.
    pub normal_agreement: f64,
    /// Fraction of non-degenerate facets whose winding normal sits in the same
    /// hemisphere as the TRUE surface normal at the facet centroid. THIS is the
    /// ground-truth check: a scribble whose stored normals are wrong-but-self-
    /// consistent scores `1.0` on `normal_agreement` yet drops here, because the
    /// off-radial facets disagree with the actual analytic surface normal.
    pub analytic_normal_agreement: f64,
    /// Facets whose winding disagrees with their stored normals (inverted/skewed).
    pub inconsistent_facets: usize,
    /// Facets pointing into the wrong hemisphere of the TRUE surface normal — the
    /// off-radial scribble count. The decisive signal for an inner-bore defect.
    pub off_surface_facets: usize,
    /// Facets narrower than the part's tolerance (smallest altitude below
    /// 1e-6 of the mesh's diagonal): their winding is decided by noise in
    /// their vertices, so they are counted here and NOT judged against the
    /// surface normal. A readout, not a gate.
    pub sub_tolerance_facets: usize,
    /// The single worst face by normal disagreement — the agent's pointer to the
    /// defect. `None` when the mesh is clean.
    pub worst_face: Option<TessFaceDefect>,
    /// Every defective face, worst first (`worst_face` is the first).
    pub defects: Vec<TessFaceDefect>,
    /// `true` when there are no degenerate facets, normal agreement clears
    /// [`Self::MIN_NORMAL_AGREEMENT`], and there are zero off-surface facets.
    /// Conservative (gross-defect only) so a clean part at a coarse chord never
    /// false-positives.
    pub clean: bool,
}

impl TessellationQuality {
    /// Soundness threshold for stored-normal agreement. Set well below `1.0` so
    /// coarse-chord numerical noise never trips it, yet far above the ~0.5–0.7 a
    /// scribbled bore scores.
    pub const MIN_NORMAL_AGREEMENT: f64 = 0.98;

    /// Soundness threshold for analytic-normal agreement. A correct (even coarse)
    /// facet always lies in the surface-normal hemisphere, so any shortfall is a
    /// genuinely off-surface (scribbled / inverted) facet.
    pub const MIN_ANALYTIC_AGREEMENT: f64 = 0.999;

    /// Build a verdict from the measured counts, deriving `clean`.
    pub fn evaluate(
        triangles: usize,
        degenerate_triangles: usize,
        normal_agreement: f64,
        analytic_normal_agreement: f64,
        inconsistent_facets: usize,
        off_surface_facets: usize,
        worst_face: Option<TessFaceDefect>,
    ) -> Self {
        let clean = degenerate_triangles == 0
            && normal_agreement >= Self::MIN_NORMAL_AGREEMENT
            && off_surface_facets == 0
            && analytic_normal_agreement >= Self::MIN_ANALYTIC_AGREEMENT;
        Self {
            triangles,
            degenerate_triangles,
            normal_agreement,
            analytic_normal_agreement,
            inconsistent_facets,
            off_surface_facets,
            sub_tolerance_facets: 0,
            defects: worst_face.iter().cloned().collect(),
            worst_face,
            clean,
        }
    }

    /// The verdict for a solid that tessellates to nothing. Such a solid is
    /// already flagged unsound by `brep_valid`/`watertight`, so an empty mesh is
    /// reported `clean` (quality is not-applicable) rather than double-penalised.
    pub fn empty() -> Self {
        Self {
            triangles: 0,
            degenerate_triangles: 0,
            normal_agreement: 1.0,
            analytic_normal_agreement: 1.0,
            inconsistent_facets: 0,
            off_surface_facets: 0,
            sub_tolerance_facets: 0,
            worst_face: None,
            defects: Vec::new(),
            clean: true,
        }
    }
}

/// Per-face mesh-shape defect — the agent's pointer to which face violates a
/// CAD mesh-quality rule and on which metric.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshFaceQualityDefect {
    pub face_id: u64,
    /// Largest facet aspect ratio on this face (longest edge / shortest edge).
    pub worst_aspect_ratio: f64,
    /// Smallest interior facet angle on this face, degrees.
    pub min_angle_deg: f64,
    /// Largest angle between a facet's winding normal and the true surface normal
    /// at its centroid, degrees.
    pub max_normal_deviation_deg: f64,
    /// Facets on this face that cross an analytical boundary (a periodic lateral
    /// facet spanning > half a period bridges the interior — the bore "wing").
    pub boundary_crossing_facets: usize,
}

/// **Mesh-quality** verdict — the render mesh measured against the established
/// CAD/FEA tessellation rules, not just "is it closed / correctly-oriented"
/// ([`TessellationQuality`]). A facet can be watertight, non-degenerate, and
/// correctly oriented yet still violate a *shape* rule — a sliver-angle triangle,
/// a triangle that bridges across a bore (the "wing"), a facet whose normal
/// strays far from the surface, or a triangle that crosses a face boundary. This
/// dimension encodes those rules so the kernel can REFUSE a badly-shaped mesh the
/// way it refuses a non-manifold one — and name the offending face + metric.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshQuality {
    pub triangles: usize,
    /// Worst (largest) facet aspect ratio over the whole mesh. REPORTED, not
    /// gated: a faithful developable lateral is legitimately *tall* (~20), so a
    /// high aspect alone is not a defect — it's a readout for the agent.
    pub worst_aspect_ratio: f64,
    /// Smallest interior facet angle over the whole mesh, degrees. REPORTED.
    pub min_angle_deg: f64,
    /// Largest angle between a facet's winding normal and the TRUE surface normal
    /// at its centroid, degrees. **GATED** — a bridging wing points tens of
    /// degrees off-surface while a faithful (even tall) facet stays within a few.
    pub max_normal_deviation_deg: f64,
    /// Facets crossing an analytical boundary — on a periodic/closed lateral, a
    /// facet whose UV spans more than half the period bridges across the interior
    /// (the bore "wing"). **GATED** — boundary conformance is a hard rule.
    pub boundary_crossing_facets: usize,
    /// The single worst face, the agent's pointer to the defect. `None` if clean.
    pub worst_face: Option<MeshFaceQualityDefect>,
    /// Every face with a defect, worst first (`worst_face` is the first).
    /// Includes faces over the readout-only shape limits; a face blocks the
    /// verdict only on the gated rules (see [`MeshFaceQualityDefect::blocks`]).
    pub defects: Vec<MeshFaceQualityDefect>,
    /// `true` when no facet crosses a boundary and the worst normal deviation is
    /// within [`Self::MAX_NORMAL_DEVIATION_DEG`].
    pub clean: bool,
}

impl MeshQuality {
    /// A facet whose winding normal strays beyond this from the true surface
    /// normal is off-surface (a bridge / fold). Well above a faithful developable
    /// facet (a few degrees) and below a folded one (tens of degrees).
    pub const MAX_NORMAL_DEVIATION_DEG: f64 = 40.0;

    /// Conservative aspect-ratio ceiling — a faithful developable lateral is
    /// legitimately tall (~20) and a planar fan can reach ~30, so this is set
    /// well above both to catch only a GROSS sliver "wing" (measured ~290 on the
    /// imported bore), not the merely-tall.
    pub const MAX_ASPECT_RATIO: f64 = 100.0;

    /// Conservative minimum-angle floor, degrees — a faithful developable facet's
    /// apex angle is ~2.8° and a fan's is ~1-2°, while a sliver "wing" collapses
    /// toward 0°. Set below the faithful floor so only a degenerate-shape facet
    /// trips it.
    pub const MIN_ANGLE_DEG: f64 = 0.5;

    pub fn evaluate(
        triangles: usize,
        worst_aspect_ratio: f64,
        min_angle_deg: f64,
        max_normal_deviation_deg: f64,
        boundary_crossing_facets: usize,
        worst_face: Option<MeshFaceQualityDefect>,
    ) -> Self {
        // `clean` (which gates `is_sound`) keys ONLY on the true mesh-TOPOLOGY
        // defects — a facet that bridges across a periodic lateral
        // (`boundary_crossing`) or folds far off the surface (`normal_deviation`).
        // Both are 0 on a clean part. Aspect ratio and min-angle are SHAPE-quality
        // readouts (reported via `worst_aspect_ratio`/`min_angle_deg` + the worst
        // face), NOT gates: a faithful tessellation routinely carries aspect ~150-
        // 290 slivers (planar fans near curved boundaries, the developable
        // collapse), so gating on them would flag every real part. They are the
        // OPTIMISATION ORACLE — the number to drive down — not a soundness bar.
        let clean = boundary_crossing_facets == 0
            && max_normal_deviation_deg <= Self::MAX_NORMAL_DEVIATION_DEG;
        Self {
            triangles,
            worst_aspect_ratio,
            min_angle_deg,
            max_normal_deviation_deg,
            boundary_crossing_facets,
            defects: worst_face.iter().cloned().collect(),
            worst_face,
            clean,
        }
    }

    /// Verdict for a solid that tessellates to nothing — already flagged unsound
    /// by `watertight`, so reported clean (quality not-applicable).
    pub fn empty() -> Self {
        Self {
            triangles: 0,
            worst_aspect_ratio: 1.0,
            min_angle_deg: 60.0,
            max_normal_deviation_deg: 0.0,
            boundary_crossing_facets: 0,
            worst_face: None,
            defects: Vec::new(),
            clean: true,
        }
    }
}

impl MeshFaceQualityDefect {
    /// The face breaks a GATED mesh rule (a facet crossing a boundary, or one
    /// folded past [`MeshQuality::MAX_NORMAL_DEVIATION_DEG`]), not only a
    /// readout limit.
    pub fn blocks(&self) -> bool {
        self.boundary_crossing_facets > 0
            || self.max_normal_deviation_deg > MeshQuality::MAX_NORMAL_DEVIATION_DEG
    }
}

/// Why an unsound certificate is unsound, on the entity to look at: one
/// failing check, the face it is on (`None` when no single face can be blamed,
/// e.g. a shell turned inside out as a whole), and what was measured. The
/// Kernel Lens turns these into `Blocking` events.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockingEvidence {
    /// The failing check, as the certificate names it (`"watertight"`, ...).
    pub conjunct: String,
    pub face: Option<crate::primitives::face::FaceId>,
    pub measured: Vec<(String, f64)>,
}

/// Which boundary a shell is within its solid — and therefore which sign the
/// volume it encloses must have when its faces point out of the material.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellRole {
    /// The solid's outer boundary: encloses positive volume.
    Outer,
    /// A cavity (`Solid::inner_shells`): its faces point INTO the cavity, away
    /// from the material, so it encloses negative volume.
    Void,
    /// A disjoint sibling body (`Solid::peer_shells`): encloses positive volume.
    Peer,
}

impl ShellRole {
    /// Short agent-facing label.
    pub fn label(&self) -> &'static str {
        match self {
            ShellRole::Outer => "outer",
            ShellRole::Void => "void",
            ShellRole::Peer => "peer",
        }
    }

    /// The sign (`+1` / `-1`) of the volume this shell encloses when every one
    /// of its faces points out of the material.
    pub fn expected_volume_sign(&self) -> f64 {
        match self {
            ShellRole::Outer | ShellRole::Peer => 1.0,
            ShellRole::Void => -1.0,
        }
    }
}

/// Witness behind `shells_outward == false`: a shell whose enclosed signed
/// volume has the wrong sign for its role — a body turned inside-out, a void
/// whose faces point into the material, or a correctly-oriented cavity filed
/// under the wrong role (a void recorded as a peer body) -- or a shell too thin
/// for its direction to be told, which is not taken to be right.
#[derive(Debug, Clone, PartialEq)]
pub struct MisorientedShell {
    pub shell_id: u32,
    pub role: ShellRole,
    /// Signed volume the shell's tessellation encloses (divergence theorem over
    /// its own triangles), in model units³.
    pub signed_volume: f64,
    /// Whether the volume is told from zero. Where it is not, the shell holds
    /// less than its meshes stand off its faces and the faces have no exact
    /// measure: `signed_volume`'s sign says nothing.
    pub verified: bool,
}

/// The Betti numbers of a solid region `M ⊂ R³`: `b0` connected pieces
/// (lumps), `b1` independent tunnels (through-holes, handles), `b2` enclosed
/// voids. See [`crate::harness::betti`] for how each is counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BettiNumbers {
    pub b0: usize,
    pub b1: usize,
    pub b2: usize,
}

impl BettiNumbers {
    /// `b0·b1·b2`, the compact form the certificate surfaces print.
    pub fn label(&self) -> String {
        format!("{}·{}·{}", self.b0, self.b1, self.b2)
    }
}

/// Tri-state verdict of the topology check: the B-Rep and mesh Betti numbers
/// agree, disagree, or were not both measured. `NotRun` is never a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopologyConsistency {
    /// Both counts were taken and all three numbers are equal.
    Consistent,
    /// Both counts were taken and differ, or the mesh is not a closed
    /// 2-manifold and so bounds no solid whose numbers could agree.
    Inconsistent,
    /// No mesh, or no B-Rep count (a shell whose Euler characteristic is not
    /// that of a closed orientable surface, or a nesting no exact
    /// classification could decide).
    NotRun,
}

impl TopologyConsistency {
    /// Wire label: `"consistent"`, `"inconsistent"`, `"not_run"`.
    pub fn label(&self) -> &'static str {
        match self {
            TopologyConsistency::Consistent => "consistent",
            TopologyConsistency::Inconsistent => "inconsistent",
            TopologyConsistency::NotRun => "not_run",
        }
    }

    /// `true` only for [`TopologyConsistency::Consistent`].
    pub fn is_sound(&self) -> bool {
        matches!(self, TopologyConsistency::Consistent)
    }
}

/// The topology certificate: the solid's Betti numbers counted twice, from
/// the exact B-Rep and from the tessellated mesh, independently, and whether
/// they agree. A mesh that quietly fills a through-hole (`b1` drops) or loses
/// a void (`b2` drops) disagrees with the B-Rep it was made from.
#[derive(Debug, Clone, PartialEq)]
pub struct TopologyCertificate {
    /// From the B-Rep: shells, each shell's genus from its own Euler count,
    /// shell nesting by exact point classification. `None` when not countable.
    pub brep: Option<BettiNumbers>,
    /// From the welded mesh: connected surfaces, each one's genus from
    /// `V − E + F`, nesting by the winding number. `None` when no mesh, or the
    /// mesh is not a closed 2-manifold, or a nesting was undecidable.
    pub mesh: Option<BettiNumbers>,
    pub consistent: TopologyConsistency,
    /// Why a count is missing, or where the two disagree. Empty when
    /// `Consistent`.
    pub notes: Vec<String>,
}

impl TopologyCertificate {
    /// A check that did not run, with the reason.
    pub fn not_run(note: impl Into<String>) -> Self {
        Self {
            brep: None,
            mesh: None,
            consistent: TopologyConsistency::NotRun,
            notes: vec![note.into()],
        }
    }
}

/// The kernel's COMPUTED verdict on a solid — never written by the caller.
/// `is_sound()` is the honest "this is a real, closed, manufacturable solid"
/// gate: a valid B-Rep that is watertight and manifold.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidityCertificate {
    /// `validate_solid_scoped` Standard verdict (mesh-independent topology).
    pub brep_valid: bool,
    /// Mesh closes (no boundary edges) at the certification chord.
    pub watertight: bool,
    /// Every edge bordered by exactly two faces (no 3+-fan non-manifold edges).
    pub manifold: bool,
    /// Tessellated-mesh Euler characteristic (V − E + F).
    pub euler_characteristic: i64,
    pub boundary_edges: usize,
    pub nonmanifold_edges: usize,
    /// Every *directed* mesh edge is traversed at most once — the consistently-
    /// wound, correctly-oriented closed surface. `false` flags a flipped-normal /
    /// non-oriented mesh (the `nurbs_loft` "B2a" class): a mesh can close (no
    /// boundary edges) and be manifold (no 3+-fan edges) yet still have two
    /// triangles winding the SAME way across a shared edge — invisible to
    /// `watertight`/`manifold`, caught only here. ANDed into `is_sound()`.
    pub oriented: bool,
    /// Directed mesh edges traversed by more than one triangle — the count behind
    /// `oriented == false`. `0` on a correctly-oriented closed mesh.
    pub inconsistent_directed_edges: usize,
    /// Every shell faces out of the material: the outer shell and each peer
    /// body enclose POSITIVE signed volume, each void NEGATIVE. `oriented` is
    /// a LOCAL check (neighbouring triangles agree with each other), so a shell
    /// turned inside-out as a whole — every face reversed together — passes it,
    /// and passes watertight, manifold and the tessellation checks too; the sign
    /// of the enclosed volume is the global fact that exposes it. ANDed into
    /// `is_sound()`. `false` also when the solid does not tessellate at all.
    pub shells_outward: bool,
    /// The shells behind `shells_outward == false`, each with its role and the
    /// signed volume it encloses. Empty when `shells_outward`.
    pub misoriented_shells: Vec<MisorientedShell>,
    /// No two non-adjacent faces cross (geometrically non-self-overlapping). A
    /// solid can be valid + watertight yet self-intersect (#70-class); this is
    /// the only check that catches it.
    pub self_intersection_free: bool,
    /// Cross-entity consistency (FIX 2): is the solid's linked construction
    /// geometry (source sketch plane + profile) co-located with the solid?
    /// Tri-state — `NotApplicable` when no sketch is linked, and it does NOT
    /// affect soundness in that case (a bare primitive stays sound).
    pub construction_consistent: ConstructionConsistency,
    /// D4 — labels consistency: are all the part's labels still backed by a
    /// holding assertion? Tri-state, `NotApplicable` when the part has no
    /// labels. A label is an ANNOTATION, not a geometric feature, so an
    /// `Inconsistent` verdict does NOT affect `is_sound()` — it is its own
    /// honest flag the agent/frontend can surface (stale labels rendered amber).
    pub labels_consistent: LabelsConsistency,
    /// Dual-eye reconcile (render-free Truth↔Semantic): every recognized feature
    /// references a live face. `Inconsistent` blocks `is_sound()` (a feature on a
    /// stale/dead face is a real defect). The render-based reconcile axes are
    /// advisory and live in the async `ReconcileReport`, not here.
    pub eyes_consistent: EyesConsistency,
    /// Display-tessellation quality — the render-mesh analogue of the topological
    /// checks above. A degenerate / inverted-normal mesh (the inner-bore scribble)
    /// is a real defect the closure/manifold checks cannot see; `clean == false`
    /// blocks `is_sound()` so the kernel cannot certify a solid that renders wrong.
    pub tessellation: TessellationQuality,
    /// Mesh-quality verdict — the render mesh against the CAD tessellation rules
    /// (boundary conformance, normal deviation, aspect/min-angle). A facet that
    /// bridges across a bore (the "wing") or crosses a face boundary is caught
    /// here even though it is watertight + correctly oriented; `clean == false`
    /// blocks `is_sound()`.
    pub mesh_quality: MeshQuality,
    /// B-Rep validation errors (stringified), empty when `brep_valid`.
    pub errors: Vec<String>,
    /// MODEL-level debris accounting — NOT this solid's fault and does NOT
    /// affect `is_sound()`. Count of faces live in the model store but owned
    /// by no solid: unattributed ORPHAN topology a broken boolean (or a
    /// partial op) can leave behind. Before this field existed, those orphans'
    /// boundary-edge errors carried `solid_id: None` and leaked into EVERY
    /// part's `brep_valid` verdict; they are now attributed at model scope and
    /// surfaced here instead, so a part's certificate reflects only ITS OWN
    /// topology while the debris stays loudly visible. `0` on a clean model.
    pub model_debris_orphan_faces: usize,
    /// Every check that makes this certificate unsound, with the faces it is
    /// on. Empty exactly when the certificate is sound on its gated checks;
    /// a failing check no face can be blamed for is kept on the solid
    /// (`face: None`), never dropped.
    pub blocking: Vec<BlockingEvidence>,
    /// MULTI-BODY DISCLOSURE — how many ADDITIONAL disjoint bodies this solid
    /// carries beyond the one bounded by its outer shell
    /// (`Solid::peer_shells.len()`). `0` for an ordinary single-lump part.
    ///
    /// A boolean can legitimately return several lumps: a union of operands
    /// that never touched, or a difference that severs a plate. The geometry is
    /// right (the Monte-Carlo and grid oracles measure it so), which is why a
    /// non-zero count does NOT block [`ValidityCertificate::is_sound`] — but
    /// "one part" and "two parts" are different answers to a caller who asked
    /// for a part, so the kernel's own verdict says which it is. Before this
    /// field, the multi-body fact existed only on an opt-in pipeline trace.
    pub peer_count: usize,
    /// TOLERANT-EDGE DISCLOSURE -- the solid's edges that carry a tolerance
    /// above [`TOLERANT_EDGE_THRESHOLD`], each with that tolerance, in edge
    /// order. Empty for a part whose every edge lies on its faces to
    /// ordinary accuracy.
    ///
    /// An imported part can hold edges whose two faces do not meet: the
    /// importer accepts such an edge up to a ceiling, at exactly its measured
    /// gap, and says so on the import report. The B-Rep check then judges the
    /// edge at that tolerance, so the solid can certify -- and without this
    /// field nothing on the certificate would say that "valid" here means
    /// "valid to within these edges' tolerances". It does not block
    /// [`ValidityCertificate::is_sound`]; it qualifies it. Anything that
    /// needs the solid finer than an edge named here (an exact mass property,
    /// a boolean or blend through that edge) has to take this into account.
    pub tolerant_edges: Vec<TolerantEdge>,
    /// The pairs of faces whose meshes cross but which run through each
    /// other no deeper than
    /// [`crate::harness::self_intersection::SELF_INTERSECTION_DEPTH_BOUND`]
    /// (one micrometre), each with its measured depth and that bound.
    ///
    /// `self_intersection_free` is true for a solid with entries here: the
    /// crossings were accepted, under a deliberate tolerance. This field is
    /// what says so -- "free of self-intersection" on such a solid means
    /// "to within one micrometre, at these faces". It does not block
    /// [`ValidityCertificate::is_sound`]; it qualifies it. Empty for a solid
    /// whose faces do not cross at all, and for one that self-intersects
    /// (which is reported as that).
    pub accepted_self_intersections:
        Vec<crate::harness::self_intersection::AcceptedSelfIntersection>,
    /// TOPOLOGY -- the solid's Betti numbers (lumps, tunnels, voids) from the
    /// exact B-Rep and from the certification mesh, counted independently,
    /// and whether they agree ([`crate::harness::betti`]). Only `Consistent`
    /// is sound: a disagreement is a mesh that filled a hole or lost a void
    /// (or a B-Rep that misfiled one), and `NotRun` is never a pass. Gated
    /// after every currently-sound CADGenBench part (70/81, 2026-11-28) and
    /// every test solid measured consistent.
    pub topology: TopologyCertificate,
    /// FIDELITY WARNING (F1, 2026-12-05) -- fans of narrow planar faces
    /// tangent to a common cylinder: a polyline or STEP faceting standing in
    /// for a round ([`crate::queries::faceting`]). It does NOT block
    /// [`ValidityCertificate::is_sound`]: the faceted solid is a closed,
    /// valid B-Rep. It says the solid is not the round it looks meant to be
    /// -- no drawing can dimension it as a radius -- naming the faces, the
    /// fitted axis and the radius. Empty for a solid with no such fan.
    pub faceted_curves: Vec<crate::queries::faceting::FacetedFan>,
}

/// An edge tolerance above this (mm) is disclosed on the solid's certificate
/// ([`ValidityCertificate::tolerant_edges`]): the bound of an edge repaired
/// as a matter of course on import.
pub const TOLERANT_EDGE_THRESHOLD: f64 = 0.01;

/// One edge named by [`ValidityCertificate::tolerant_edges`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TolerantEdge {
    pub edge: u32,
    /// The tolerance the edge carries (mm): how far it may lie off its faces.
    pub tolerance: f64,
}

impl ValidityCertificate {
    pub fn is_sound(&self) -> bool {
        self.brep_valid
            && self.watertight
            && self.manifold
            && self.oriented
            && self.shells_outward
            && self.self_intersection_free
            && self.construction_consistent.is_sound()
            && self.eyes_consistent.is_sound()
            && self.tessellation.clean
            && self.mesh_quality.clean
            && self.topology.consistent.is_sound()
    }
}

/// What the kernel actually made for a solid, and whether it is real — the
/// answer to a ground-truth query, assembled without consulting the agent.
#[derive(Debug, Clone)]
pub struct GroundTruth {
    pub solid_id: SolidId,
    pub provenance: Option<SolidProvenance>,
    pub certificate: ValidityCertificate,
}

impl GroundTruth {
    /// A one-line honest summary for an agent/log.
    pub fn summary(&self) -> String {
        let origin = self
            .provenance
            .as_ref()
            .map(|p| p.created_by.label())
            .unwrap_or_else(|| "unrecorded".into());
        format!(
            "solid {} — origin={} designed={} sound={} (brep_valid={} watertight={} manifold={} oriented={} shells_outward={} euler={} construction={} labels={} tess_clean={} normal_agreement={:.3} degenerate={})",
            self.solid_id,
            origin,
            self.provenance
                .as_ref()
                .map(|p| p.created_by.is_designed())
                .unwrap_or(false),
            self.certificate.is_sound(),
            self.certificate.brep_valid,
            self.certificate.watertight,
            self.certificate.manifold,
            self.certificate.oriented,
            self.certificate.shells_outward,
            self.certificate.euler_characteristic,
            self.certificate.construction_consistent.label(),
            self.certificate.labels_consistent.label(),
            self.certificate.tessellation.clean,
            self.certificate.tessellation.normal_agreement,
            self.certificate.tessellation.degenerate_triangles,
        ) + &format!(
            " analytic_agreement={:.3} off_surface={} | mesh_clean={} worst_aspect={:.1} min_angle={:.1} max_normal_dev={:.1} boundary_crossing={}",
            self.certificate.tessellation.analytic_normal_agreement,
            self.certificate.tessellation.off_surface_facets,
            self.certificate.mesh_quality.clean,
            self.certificate.mesh_quality.worst_aspect_ratio,
            self.certificate.mesh_quality.min_angle_deg,
            self.certificate.mesh_quality.max_normal_deviation_deg,
            self.certificate.mesh_quality.boundary_crossing_facets,
        ) + &format!(
            " | topology={} b_brep={} b_mesh={}",
            self.certificate.topology.consistent.label(),
            self.certificate
                .topology
                .brep
                .map(|b| b.label())
                .unwrap_or_else(|| "-".into()),
            self.certificate
                .topology
                .mesh
                .map(|b| b.label())
                .unwrap_or_else(|| "-".into()),
        ) + &if self.certificate.tolerant_edges.is_empty() {
            String::new()
        } else {
            // Tolerant-edge disclosure: valid to within these edges' tolerances.
            format!(
                " | ⚠ {} tolerant edge(s), widest {:.3e} mm",
                self.certificate.tolerant_edges.len(),
                self.certificate
                    .tolerant_edges
                    .iter()
                    .map(|e| e.tolerance)
                    .fold(0.0_f64, f64::max)
            )
        } + &if self.certificate.accepted_self_intersections.is_empty() {
            String::new()
        } else {
            // Accepted-crossing disclosure: free of self-intersection only
            // to within the stated bound, at these faces.
            format!(
                " | ⚠ {} face pair(s) cross within {:.1e} mm, deepest {:.3e} mm",
                self.certificate.accepted_self_intersections.len(),
                crate::harness::self_intersection::SELF_INTERSECTION_DEPTH_BOUND,
                self.certificate
                    .accepted_self_intersections
                    .iter()
                    .map(|a| a.depth)
                    .fold(0.0_f64, f64::max)
            )
        } + &if self.certificate.faceted_curves.is_empty() {
            String::new()
        } else {
            // Fidelity warning (F1): flat faces standing in for a round.
            // Sound -- but not the round it looks meant to be.
            format!(
                " | ⚠ {} faceted round(s): {}",
                self.certificate.faceted_curves.len(),
                self.certificate
                    .faceted_curves
                    .iter()
                    .map(|f| format!("{} flat faces ≈ R{:.3}", f.faces.len(), f.radius))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } + &if self.certificate.peer_count > 0 {
            // Multi-body disclosure — the result is several disjoint lumps, not
            // one. Sound, but a different answer than "a part".
            format!(
                " | ⚠ multi-body: {} peer body(ies) beyond the outer shell",
                self.certificate.peer_count
            )
        } else {
            String::new()
        } + &if self.certificate.model_debris_orphan_faces > 0 {
            // Model-level honesty signal — NOT this part's fault, does not
            // touch `sound`, but kept loudly visible in the ambient verdict.
            format!(
                " | ⚠ model debris: {} orphan face(s)",
                self.certificate.model_debris_orphan_faces
            )
        } else {
            String::new()
        }
    }
}

/// **P1 enforcement (verification cadence promoted from steering to
/// constraint).** The freshness-gated answer to "is this part sound RIGHT
/// NOW" — honestly scoped to what has actually been verified since the
/// part's LAST MUTATION, never to what was true before it.
///
/// Built on the SAME precise mutation seams that already invalidate the
/// kernel's certificate memoization
/// ([`Solid::invalidate_certificate`](crate::primitives::solid::Solid::invalidate_certificate),
/// fired by the `record_operation` funnel) — but reads a SEPARATE field,
/// [`Solid::verified_certificate`](crate::primitives::solid::Solid::verified_certificate),
/// not the memoization cache itself. The memoization cache
/// (`cached_certificate`) is ALSO dirtied by `SolidStore::get_mut`'s
/// conservative backstop on any mutable touch — including a benign
/// cache-warming read like mass-properties — which is harmless for
/// memoization (a wasted recompute, never a wrong answer) but would be
/// actively WRONG here: it would flip a just-verified part back to `Stale`
/// on the next incidental read, not because anything mutated, but because
/// an unrelated cache warmed. `verified_certificate` is set only when
/// [`BRepModel::certificate`](crate::primitives::topology_builder::BRepModel::certificate)
/// genuinely recomputes and cleared only by the precise seams, so it
/// answers "mutated since the last full verification", not "is the
/// memoization cache currently warm".
///
/// [`BRepModel::soundness_reading`](crate::primitives::topology_builder::BRepModel::soundness_reading)
/// reads that field WITHOUT recomputing — unlike [`BRepModel::certificate`],
/// which self-heals a dirty memoization cache by recomputing on the spot.
/// That self-heal is correct for the kernel's OWN internal callers (they
/// need a true answer right now to make a decision), but wrong for a
/// surface reporting soundness TO an agent: a silent recompute would let a
/// caller who never asked to re-verify get a "fresh" answer anyway, exactly
/// reproducing the "steering, not constraint" failure (nothing actually
/// forces the explicit verify step to happen — it just happens for free
/// behind every read).
///
/// `Stale` is a THIRD variant, not a `bool` and not folded into `Unsound` —
/// structurally distinct so a caller that pattern-matches `Sound`/`Unsound`
/// cannot silently coerce a `Stale` reading into a pass, and so no
/// certificate field (fresh or otherwise) is available to read out of it —
/// there is nothing to fabricate a `sound: true` from.
#[derive(Debug, Clone, PartialEq)]
pub enum SoundnessReading {
    /// A full certificate was computed since this solid's last mutation and
    /// it is sound.
    Sound(ValidityCertificate),
    /// A full certificate was computed since this solid's last mutation and
    /// it is NOT sound — a real, CURRENT defect (see the certificate).
    Unsound(ValidityCertificate),
    /// This solid was mutated (or never certified) since its last full
    /// verification. No certificate — fresh or cached — backs this reading.
    /// The remedy is always the same: call `verify_part` (which runs
    /// [`BRepModel::certify_solid`]) before trusting or exporting this
    /// geometry.
    Stale { solid_id: SolidId },
}

impl SoundnessReading {
    /// Build a reading from the solid's cache state alone — NEVER computes.
    /// `pub(crate)` — the sole caller is
    /// [`BRepModel::soundness_reading`](crate::primitives::topology_builder::BRepModel::soundness_reading),
    /// the one seam allowed to read the cache without triggering a compute.
    pub(crate) fn from_cache(cached: Option<ValidityCertificate>, solid_id: SolidId) -> Self {
        match cached {
            Some(cert) if cert.is_sound() => SoundnessReading::Sound(cert),
            Some(cert) => SoundnessReading::Unsound(cert),
            None => SoundnessReading::Stale { solid_id },
        }
    }

    /// `true` only for a FRESH, verified-sound reading. `false` for both
    /// `Unsound` and `Stale` — a caller that only checks `is_sound()` still
    /// gets the honest answer for a stale part (never a false pass).
    pub fn is_sound(&self) -> bool {
        matches!(self, SoundnessReading::Sound(_))
    }

    /// `true` when this solid has not been fully verified since its last
    /// mutation (or never at all).
    pub fn is_stale(&self) -> bool {
        matches!(self, SoundnessReading::Stale { .. })
    }

    /// The backing certificate, when this reading is `Sound`/`Unsound`.
    /// `None` for `Stale` — there is no certificate to hand back.
    pub fn certificate(&self) -> Option<&ValidityCertificate> {
        match self {
            SoundnessReading::Sound(c) | SoundnessReading::Unsound(c) => Some(c),
            SoundnessReading::Stale { .. } => None,
        }
    }

    /// One-line honest status label for logs/wire payloads: `"sound"`,
    /// `"unsound"`, or `"stale"`.
    pub fn status_label(&self) -> &'static str {
        match self {
            SoundnessReading::Sound(_) => "sound",
            SoundnessReading::Unsound(_) => "unsound",
            SoundnessReading::Stale { .. } => "stale",
        }
    }

    /// The always-actionable remedy for a `Stale` reading. Named once here
    /// so every surface that reports staleness (truth, DFM, evidence pack,
    /// export refusal) points the agent at the SAME next step.
    pub const STALE_REMEDY: &'static str =
        "call verify_part (or POST …/perception with fast:false) to run a full \
         verification before trusting or exporting this geometry";
}

#[cfg(test)]
impl ValidityCertificate {
    /// Construct a fully-sound certificate for use in unit tests. Every field
    /// is set to its sound value; callers mutate individual fields to exercise
    /// specific blocking conditions.
    pub fn fully_sound_for_test() -> Self {
        Self {
            brep_valid: true,
            watertight: true,
            manifold: true,
            oriented: true,
            shells_outward: true,
            misoriented_shells: vec![],
            self_intersection_free: true,
            construction_consistent: ConstructionConsistency::NotApplicable,
            labels_consistent: LabelsConsistency::NotApplicable,
            eyes_consistent: EyesConsistency::Consistent,
            tessellation: TessellationQuality::empty(),
            mesh_quality: MeshQuality::empty(),
            euler_characteristic: 2,
            boundary_edges: 0,
            nonmanifold_edges: 0,
            inconsistent_directed_edges: 0,
            errors: vec![],
            model_debris_orphan_faces: 0,
            // A single-lump part: no sibling bodies to disclose.
            peer_count: 0,
            tolerant_edges: vec![],
            accepted_self_intersections: vec![],
            faceted_curves: vec![],
            topology: TopologyCertificate {
                brep: Some(BettiNumbers {
                    b0: 1,
                    b1: 0,
                    b2: 0,
                }),
                mesh: Some(BettiNumbers {
                    b0: 1,
                    b1: 0,
                    b2: 0,
                }),
                consistent: TopologyConsistency::Consistent,
                notes: vec![],
            },
            blocking: vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eyes_inconsistent_blocks_soundness() {
        // Build a minimal otherwise-sound certificate and flip eyes_consistent.
        let mut cert = ValidityCertificate::fully_sound_for_test();
        assert!(cert.is_sound());
        cert.eyes_consistent = EyesConsistency::Inconsistent;
        assert!(!cert.is_sound(), "Inconsistent eyes must block is_sound");
        cert.eyes_consistent = EyesConsistency::NotApplicable;
        assert!(
            cert.is_sound(),
            "NotApplicable must not regress a sound part"
        );
    }

    #[test]
    fn topology_inconsistent_or_not_run_blocks_soundness() {
        let mut cert = ValidityCertificate::fully_sound_for_test();
        assert!(cert.is_sound());
        cert.topology.consistent = TopologyConsistency::Inconsistent;
        assert!(!cert.is_sound(), "disagreeing Betti numbers block is_sound");
        cert.topology.consistent = TopologyConsistency::NotRun;
        assert!(
            !cert.is_sound(),
            "a topology check that did not run is not a pass"
        );
    }
}
