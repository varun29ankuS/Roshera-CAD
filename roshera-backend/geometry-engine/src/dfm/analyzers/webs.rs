//! Thin material between two faces that are not a parallel or coaxial pair:
//! the web beside a hole, the web between two holes, a tapering rib.
//!
//! ## What counts as a wall here
//!
//! Two faces hold a wall between them when some point `p` of the one has a
//! foot `a` on the other such that
//!
//! 1. `a` is the nearest point of the other face's surface, and lies on the
//!    trimmed face;
//! 2. `p` is BEHIND the other face: the straight line from `a` to `p` starts
//!    into material. The gap between two bosses starts into air, so it never
//!    counts;
//! 3. the outward side at `p` points on along that line to within
//!    [`FACING_LIMIT_DEG`]: the line leaves the material there. This is one
//!    test on the two outward normals. There is no table of which kinds of
//!    face go together.
//!
//! The wall's thickness is the shortest such line.
//!
//! ## How it is measured
//!
//! * In closed form where the two surfaces have a common normal (a hole
//!   along a side face, two parallel or crossing holes, a hole near a round
//!   rim): that line is the shortest possible, so once it is shown to lie on
//!   both trimmed faces the number is exact. One exception: across a face
//!   that bulges, a crossing bore is deepest there, and the number is only
//!   the most the wall can have.
//! * Otherwise the shortest line ends on the edge of a trimmed face. The
//!   face is halved again and again, keeping a proven lower bound for every
//!   piece (moving a point by `x` changes its distance by at most `x`),
//!   until the bound and a line actually found agree. The result carries
//!   both numbers.
//! * Before that the pair must hold a line at least [`RIM`] inside the edges
//!   of both faces. Two faces that stand opposite each other only along a
//!   line, one ending where the other begins, hold no wall: the material
//!   there lies between their neighbours, which are measured themselves.
//! * If no line is found but none can be excluded either, the pair is a
//!   [`PossibleWall`] with its proven lower bound. A rule clears it when the
//!   bound clears the limit and refuses by name when not.
//!
//! ## What is proven not to be a wall
//!
//! A hole square to a plane (their outward sides are always at 90 degrees),
//! planes less than 45 degrees apart from each other's back, faces whose
//! trimmed regions never stand opposite each other, and faces that merely
//! touch along an edge.
//!
//! ## Named limits
//!
//! Faces that overlap only in a strip narrower than twice [`RIM`] are not
//! taken for a wall.
//!
//! Two faces running together into a sharp edge have no smallest thickness
//! above zero; they are reported as a possible wall that "tapers to a sharp
//! edge", never as a number. The exception is a bore breaking out across a
//! bulging face: its thickest place is given as "at most". A round bar's own diameter is not a wall
//! between two faces and is not judged.

use std::cmp::Ordering;
use std::collections::{BTreeSet, BinaryHeap};
use std::rc::Rc;

use super::face_region::{Carrier, FaceRegion};
use super::thickness::{FacePair, PairKind, PossibleWall};
use crate::dfm::report::{Derivation, DfmValue, SurfaceKind};
use crate::math::enclosure::Interval;
use crate::math::{Point3, Vector3};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;

/// Faces further than this from standing back to back are not a wall.
pub(crate) const FACING_LIMIT_DEG: f64 = 45.0;
/// Two directions are parallel when `|a.b|` is this close to 1 (the same
/// line the parallel-plane and coaxial pairs draw, so no pair falls between).
const PARALLEL_DOT: f64 = 1e-9;
/// An axis is parallel to a plane below this sine.
const ALONG_PLANE_SIN: f64 = 1e-6;
/// Axes closer than this are one axis: the coaxial pair measures those.
const SAME_AXIS: f64 = 1e-6;
/// The search stops when bound and found line agree to this, mm, or to this
/// share of the line where that is more.
const SEARCH_TOL: f64 = 1e-4;
const SEARCH_SHARE: f64 = 2e-3;
/// How far inside both faces' edges a wall must reach at some place, mm: as
/// far as a STEP edge may stand off its face.
const RIM: f64 = 0.05;
/// And how far inside the facing limit, radians.
const FACING_RIM: f64 = 0.01;
/// Smallest piece looked at, mm.
const SMALLEST_PIECE: f64 = 1e-3;
/// Most pieces looked at for one pair.
const MOST_PIECES: usize = 20_000;
/// Two faces are taken to touch below this distance, mm: along a shared
/// edge (a STEP edge may stand 0.04 off its faces), and otherwise.
const TOUCH_SHARED: f64 = 0.05;
const TOUCH: f64 = 0.01;
/// How two crossing cylinders are measured.
const CROSSING: &str = "two crossing cylinders: axis distance and radii, along the common normal";

/// A face with everything the search needs.
pub(crate) struct WebFace {
    pub(crate) face: FaceId,
    pub(crate) region: FaceRegion,
    pub(crate) edges: BTreeSet<EdgeId>,
    space_box: ([f64; 3], [f64; 3]),
}

impl WebFace {
    pub(crate) fn new(face: FaceId, region: FaceRegion, edges: BTreeSet<EdgeId>) -> Self {
        Self {
            face,
            space_box: region.space_box(),
            region,
            edges,
        }
    }

    fn is_plane(&self) -> bool {
        matches!(self.region.carrier, Carrier::Plane { .. })
    }
    /// A round face bulging out of the part.
    fn bulges(&self) -> bool {
        matches!(self.region.carrier, Carrier::Cylinder { sign, .. } if sign > 0.0)
    }
    /// A bore wall.
    fn is_hollow(&self) -> bool {
        matches!(self.region.carrier, Carrier::Cylinder { sign, .. } if sign < 0.0)
    }
    /// Distance between the two faces' boxes: no line is shorter.
    fn box_gap(&self, other: &Self) -> f64 {
        let ((al, ah), (bl, bh)) = (self.space_box, other.space_box);
        (0..3)
            .map(|k| (bl[k] - ah[k]).max(al[k] - bh[k]).max(0.0).powi(2))
            .sum::<f64>()
            .sqrt()
    }
}

/// Every web among `faces`. `thinnest` is the thinnest wall already known;
/// webs of `reach` or more are listed only when one is the thinnest wall of
/// all.
pub(crate) fn webs(
    faces: &[WebFace],
    thinnest: f64,
    reach: f64,
) -> (Vec<FacePair>, Vec<PossibleWall>) {
    let mut pairs: Vec<FacePair> = Vec::new();
    let mut possible: Vec<PossibleWall> = Vec::new();
    let mut open: Vec<(f64, &WebFace, &WebFace)> = Vec::new();
    for (i, f) in faces.iter().enumerate() {
        for g in &faces[i + 1..] {
            // The plane, or else the bulging face, is the one measured from.
            let (a, b) = if g.is_plane() || (!f.is_plane() && g.bulges()) {
                (g, f)
            } else {
                (f, g)
            };
            if can_never_face(&a.region.carrier, &b.region.carrier) {
                continue;
            }
            match common_normal(a, b) {
                Some((value, _)) if value <= touching(touch_of(a, b)) => {
                    possible.push(sharp_edge(a, b, PairKind::Web, None));
                }
                // Across a bulging face the common normal is the THICKEST
                // place: the wall is no thicker than this, and may thin out
                // to nothing further along.
                Some((value, how)) if how == CROSSING && a.bulges() => {
                    match Interval::enclosing(0.0, value) {
                        Ok(range) if value < reach => pairs.push(FacePair {
                            face_a: a.face.min(b.face),
                            face_b: a.face.max(b.face),
                            thickness: DfmValue::bounded_upper(&range, how, 0, true),
                            kind: PairKind::Web,
                            widest: None,
                        }),
                        _ => open.push((a.box_gap(b), a, b)),
                    }
                }
                Some((value, how)) => pairs.push(FacePair {
                    face_a: a.face.min(b.face),
                    face_b: a.face.max(b.face),
                    thickness: DfmValue::new(
                        value,
                        Derivation::Analytic {
                            surface_type: SurfaceKind::Cylinder,
                            method: how.to_string(),
                        },
                    ),
                    kind: PairKind::Web,
                    widest: None,
                }),
                None => open.push((a.box_gap(b), a, b)),
            }
        }
    }
    let mut thinnest = pairs
        .iter()
        .map(|p| p.thickness.value)
        .fold(thinnest, f64::min);
    open.sort_by(|x, y| x.0.total_cmp(&y.0));

    for (gap, a, b) in open {
        let taper = a.is_plane() && b.is_plane();
        // Tapers are always settled: a maximum-wall rule reads them too.
        let cut = if taper {
            f64::INFINITY
        } else {
            thinnest.max(reach)
        };
        if gap >= cut {
            continue;
        }
        let touch = touch_of(a, b);
        if !shadows_meet(a, b) {
            continue;
        }
        let kind = if taper {
            PairKind::Taper
        } else {
            PairKind::Web
        };
        let widest = taper.then(|| deepest(a, b));
        if widest.is_some_and(|w| w <= touch) {
            continue; // all of B stands in front of A
        }
        let (face_a, face_b) = (a.face.min(b.face), a.face.max(b.face));
        let maybe = |at_least: f64, why: String| PossibleWall {
            face_a,
            face_b,
            at_least: at_least.max(0.0),
            kind,
            widest,
            why,
        };
        let found = shortest_line(a, b, touch, cut);
        match found.line {
            Some(line) if line <= touching(touch) => {
                possible.push(sharp_edge(a, b, kind, widest));
            }
            // A bulging face curves away from the other one; and a shortest
            // line that leans on the facing limit would be shorter still
            // with another limit. Neither is a caliper reading.
            Some(_)
                if a.bulges() && !b.is_hollow()
                    || b.bulges()
                    || !taper && found.slant > FACING_LIMIT_DEG.to_radians() - 2.0 * FACING_RIM =>
            {
                possible.push(maybe(
                    found.at_least,
                    format!(
                        "faces {face_a} and {face_b} stand opposite each other only at a slant, \
                         so no one thickness can be given"
                    ),
                ));
            }
            Some(line) => {
                let Ok(range) = Interval::enclosing(found.at_least.min(line), line) else {
                    continue;
                };
                thinnest = thinnest.min(line);
                pairs.push(FacePair {
                    face_a,
                    face_b,
                    thickness: DfmValue::bounded_upper(
                        &range,
                        "shortest line square to one face and ending on the other, both \
                         within their edges",
                        found.pieces,
                        found.settled,
                    ),
                    kind,
                    widest,
                });
            }
            None if found.at_least >= cut => {}
            None => possible.push(maybe(
                found.at_least,
                format!(
                    "faces {face_a} and {face_b} come close, but whether they stand opposite \
                     each other is not settled"
                ),
            )),
        }
    }
    pairs.retain(|p| {
        p.kind == PairKind::Taper || p.thickness.value < reach || p.thickness.value <= thinnest
    });
    possible.retain(|p| p.kind == PairKind::Taper || p.at_least < reach || p.at_least < thinnest);
    (pairs, possible)
}

/// Below this distance the two faces are taken to touch.
fn touch_of(a: &WebFace, b: &WebFace) -> f64 {
    if a.edges.intersection(&b.edges).next().is_some() {
        TOUCH_SHARED
    } else {
        TOUCH
    }
}

/// The two faces run together: there is material between them, and no
/// smallest thickness above zero.
fn sharp_edge(a: &WebFace, b: &WebFace, kind: PairKind, widest: Option<f64>) -> PossibleWall {
    let (face_a, face_b) = (a.face.min(b.face), a.face.max(b.face));
    PossibleWall {
        face_a,
        face_b,
        at_least: 0.0,
        kind,
        widest,
        why: format!("the material between faces {face_a} and {face_b} tapers to a sharp edge"),
    }
}

/// Could B's shadow, cast square onto plane A, reach A's outline? Judged by
/// B's box, so `false` is certain. `true` when A is not a plane.
fn shadows_meet(a: &WebFace, b: &WebFace) -> bool {
    if !a.is_plane() {
        return true;
    }
    let (lo, hi) = b.space_box;
    let [u0, u1, v0, v1] = a.region.bounds;
    let mut shadow = [
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    for x in [lo[0], hi[0]] {
        for y in [lo[1], hi[1]] {
            for z in [lo[2], hi[2]] {
                let [u, v] = a.region.carrier.uv(Point3::new(x, y, z));
                shadow = [
                    shadow[0].min(u),
                    shadow[1].max(u),
                    shadow[2].min(v),
                    shadow[3].max(v),
                ];
            }
        }
    }
    let slack = a.region.fuzz;
    shadow[0] <= u1 + slack
        && shadow[1] >= u0 - slack
        && shadow[2] <= v1 + slack
        && shadow[3] >= v0 - slack
}

/// Greatest depth of `b`'s boundary behind plane `a`: nothing between two
/// planes is thicker (depth is linear, so it peaks at a corner).
fn deepest(a: &WebFace, b: &WebFace) -> f64 {
    let Carrier::Plane { origin, normal, .. } = a.region.carrier else {
        return f64::INFINITY;
    };
    b.region
        .boundary_points()
        .map(|p| -(p - origin).dot(&normal))
        .fold(0.0f64, f64::max)
}

/// The two surfaces can nowhere stand back to back.
fn can_never_face(a: &Carrier, b: &Carrier) -> bool {
    let limit = FACING_LIMIT_DEG.to_radians().cos();
    match (a, b) {
        (Carrier::Plane { normal: n, .. }, Carrier::Plane { normal: m, .. }) => {
            // Exactly parallel planes are the parallel-plane pair's.
            -n.dot(m) < limit || parallel(n, m)
        }
        (Carrier::Plane { normal: n, .. }, Carrier::Cylinder { axis, .. })
        | (Carrier::Cylinder { axis, .. }, Carrier::Plane { normal: n, .. }) => {
            // The wall's outward sides are all square to its axis.
            n.cross(axis).magnitude() < limit
        }
        (
            Carrier::Cylinder {
                axis: k, origin: o, ..
            },
            Carrier::Cylinder {
                axis: l, origin: q, ..
            },
        ) => {
            // Coaxial cylinders are the coaxial pair's.
            parallel(k, l) && off_axis(*q - *o, k).magnitude() <= SAME_AXIS
        }
    }
}

fn parallel(a: &Vector3, b: &Vector3) -> bool {
    (a.dot(b).abs() - 1.0).abs() <= PARALLEL_DOT
}

fn off_axis(d: Vector3, k: &Vector3) -> Vector3 {
    d - *k * d.dot(k)
}

/// Angles the common normal is tried at, beside the exact one: a face often
/// ends exactly there (a round running tangent into a flat). The value is
/// the limit of lines on the face, and stays exact.
fn nudges(radius: f64) -> [f64; 5] {
    let wide = (TOUCH_SHARED / radius).min(0.05);
    [0.0, 1e-3, -1e-3, wide, -wide]
}

/// Thickness along the common normal of the two surfaces, when that line
/// lies on both trimmed faces, and how it was measured.
fn common_normal(a: &WebFace, b: &WebFace) -> Option<(f64, &'static str)> {
    let Carrier::Cylinder {
        origin: ob,
        axis: kb,
        radius: rb,
        ..
    } = b.region.carrier
    else {
        return None;
    };
    // Candidate feet: (point of A, point of B, do they run along a line?).
    let mut feet: Vec<(Point3, Point3, bool)> = Vec::new();
    let how = match a.region.carrier {
        Carrier::Plane { origin, normal, .. } => {
            if normal.dot(&kb).abs() > ALONG_PLANE_SIN {
                return None;
            }
            for side in [1.0, -1.0] {
                let p = ob + normal * (side * rb);
                feet.push((p - normal * (p - origin).dot(&normal), p, true));
            }
            "plane beside a parallel cylinder: axis distance and radius, along the common normal"
        }
        Carrier::Cylinder {
            origin: oa,
            axis: ka,
            radius: ra,
            ..
        } => {
            let cross = ka.cross(&kb);
            let (ca, cb, w, line, how) = if parallel(&ka, &kb) {
                let w = off_axis(ob - oa, &ka);
                let foot = oa + w;
                (
                    oa,
                    foot,
                    w.normalize().ok()?,
                    true,
                    "two parallel cylinders: axis distance and radii, along the common normal",
                )
            } else {
                let w = cross.normalize().ok()?;
                // Nearest points of the two axes.
                let d = ob - oa;
                let den = cross.dot(&cross);
                let s = d.cross(&kb).dot(&cross) / den;
                let t = d.cross(&ka).dot(&cross) / den;
                (oa + ka * s, ob + kb * t, w, false, CROSSING)
            };
            for sa in [1.0, -1.0] {
                for sb in [1.0, -1.0] {
                    feet.push((ca + w * (sa * ra), cb + w * (sb * rb), line));
                }
            }
            how
        }
    };
    let mut best: Option<f64> = None;
    for (pa, pb, line) in feet {
        let (uva, uvb) = (a.region.carrier.uv(pa), b.region.carrier.uv(pb));
        let (na, nb) = (a.region.carrier.at(uva).1, b.region.carrier.at(uvb).1);
        let value = -(pb - pa).dot(&na);
        if na.dot(&nb) > -0.5 || value <= 0.0 || best.is_some_and(|v| v <= value) {
            continue;
        }
        // The far side of a round face is not the foot of this line: the
        // nearest point to `pb` is, and only that one is tested below.
        if (a.region.carrier.at(a.region.carrier.uv(pb)).0 - pa).magnitude() > TOUCH {
            continue;
        }
        let on_both = if line {
            on_both_along(a, b, uvb, kb, rb)
        } else {
            on_both_at(a, b, uvb, rb)
        };
        if on_both {
            best = Some(value);
        }
    }
    best.map(|v| (v, how))
}

/// Do both faces hold a common stretch of the line along `b`'s axis at `uvb`?
fn on_both_along(a: &WebFace, b: &WebFace, uvb: [f64; 2], kb: Vector3, rb: f64) -> bool {
    nudges(rb).into_iter().any(|turn| {
        let u = uvb[0] + turn * rb;
        let start = b.region.carrier.at([u, 0.0]).0;
        let foot = a.region.carrier.uv(start);
        let (dir, flip) = match a.region.carrier {
            Carrier::Plane { e1, e2, .. } => ([kb.dot(&e1), kb.dot(&e2)], 1.0),
            Carrier::Cylinder { axis, .. } => {
                ([0.0, 1.0], if axis.dot(&kb) < 0.0 { -1.0 } else { 1.0 })
            }
        };
        let (Some(on_b), Some(on_a)) = (
            b.region.stretches([u, 0.0], [0.0, 1.0]),
            a.region.stretches(foot, dir),
        ) else {
            return false;
        };
        let least = a.region.fuzz + b.region.fuzz + 1e-6;
        on_b.iter().any(|s| {
            on_a.iter().any(|t| {
                let t = [
                    (flip * t[0]).min(flip * t[1]),
                    (flip * t[0]).max(flip * t[1]),
                ];
                s[1].min(t[1]) - s[0].max(t[0]) > least
            })
        })
    })
}

/// Do both faces hold the one point at `uvb` (or right beside it)?
fn on_both_at(a: &WebFace, b: &WebFace, uvb: [f64; 2], rb: f64) -> bool {
    let steps = nudges(rb);
    steps.iter().any(|s| {
        [[s * rb, 0.0], [0.0, s * rb]].into_iter().any(|d| {
            let uv = [uvb[0] + d[0], uvb[1] + d[1]];
            b.region.contains(uv) && {
                let p = b.region.carrier.at(uv).0;
                a.region.contains(a.region.carrier.uv(p))
            }
        })
    })
}

/// Do two coaxial walls (one inside the other) stand opposite each other
/// anywhere: at one angle AND one height? Their heights alone overlapping is
/// not enough, a rib may stand on the far side of the bore.
pub(crate) fn coaxial_walls_overlap(a: &FaceRegion, b: &FaceRegion) -> Option<bool> {
    const ROUND: usize = 360;
    let (Carrier::Cylinder { axis: ka, .. }, Carrier::Cylinder { axis: kb, .. }) =
        (a.carrier, b.carrier)
    else {
        return None;
    };
    let flip = if ka.dot(&kb) < 0.0 { -1.0 } else { 1.0 };
    let [u0, u1, _, _] = b.bounds;
    let mut unread = 0;
    for k in 0..ROUND {
        let u = u0 + (u1 - u0) * (k as f64 + 0.37) / ROUND as f64;
        let start = b.carrier.at([u, 0.0]).0;
        let (Some(on_b), Some(on_a)) = (
            b.stretches([u, 0.0], [0.0, 1.0]),
            a.stretches(a.carrier.uv(start), [0.0, 1.0]),
        ) else {
            unread += 1;
            continue;
        };
        let least = a.fuzz + b.fuzz + 1e-9;
        if on_b.iter().any(|s| {
            on_a.iter().any(|t| {
                let t = [
                    (flip * t[0]).min(flip * t[1]),
                    (flip * t[0]).max(flip * t[1]),
                ];
                s[1].min(t[1]) - s[0].max(t[0]) > least
            })
        }) {
            return Some(true);
        }
    }
    (unread == 0).then_some(false)
}

/// Lines up to this long are the touching of two faces, not a wall.
fn touching(touch: f64) -> f64 {
    touch + 3.0 * SMALLEST_PIECE
}

/// What the search found.
struct Found {
    /// No line is shorter than this (above the touching distance).
    at_least: f64,
    /// Shortest line actually found.
    line: Option<f64>,
    /// How far B leans from square to that line, radians.
    slant: f64,
    pieces: usize,
    /// The search finished; it did not run out of pieces.
    settled: bool,
}

/// A rectangle of face B's layout still to be looked at.
struct Piece {
    at_least: f64,
    middle: [f64; 2],
    half: [f64; 2],
    /// Boundary pieces of A and of B that can matter here.
    edge_a: Rc<Vec<u32>>,
    edge_b: Rc<Vec<u32>>,
}
impl PartialEq for Piece {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for Piece {}
impl PartialOrd for Piece {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Piece {
    // The heap gives the largest first; the smallest bound is wanted.
    fn cmp(&self, o: &Self) -> Ordering {
        o.at_least.total_cmp(&self.at_least)
    }
}

/// One point of B seen from A.
struct Seen {
    /// Distance behind A's surface (negative: in front of it, in air).
    depth: f64,
    foot: [f64; 2],
    /// Direction from the foot to the point.
    way: Vector3,
    /// While the point moves by `r`, the foot moves by at most `stretch(r)`
    /// and the direction turns by at most `turn(r)`.
    from_axis: Option<(f64, f64)>,
}

fn see(a: &Carrier, p: Point3) -> Seen {
    match a {
        Carrier::Plane { origin, normal, .. } => Seen {
            depth: -(p - *origin).dot(normal),
            foot: a.uv(p),
            way: *normal * -1.0,
            from_axis: None,
        },
        Carrier::Cylinder {
            origin,
            axis,
            radius,
            sign,
            ..
        } => {
            let out = off_axis(p - *origin, axis);
            let off = out.magnitude();
            let way = if off > 1e-12 {
                out * (-sign / off)
            } else {
                Vector3::new(0.0, 0.0, 0.0)
            };
            Seen {
                depth: sign * (radius - off),
                foot: a.uv(p),
                way,
                from_axis: Some((off, *radius)),
            }
        }
    }
}

/// Shortest line from face A into the material behind it to face B, above
/// `touch` and below `cut`; no line when the two stand opposite each other
/// nowhere, or only along a line.
fn shortest_line(a: &WebFace, b: &WebFace, touch: f64, cut: f64) -> Found {
    let any = search(a, b, touch, cut, None);
    let Some(first) = any.line else {
        return any;
    };
    if first <= touching(touch) {
        return any;
    }
    let (floor, near) = thinnest_corner(a, b).unwrap_or((touch, first));
    let known = Some((first.min(near), any.slant));
    let mut found = search(a, b, touch.max(floor), cut, known);
    found.pieces += any.pieces;
    found
}

/// For two planes: the least depth of B behind A over the area where the two
/// outlines overlap, and a line actually lying on both faces beside it. The
/// depth is linear there, so it is least at a corner of the overlap: a
/// corner of the one outline inside the other, or a crossing of the two.
fn thinnest_corner(a: &WebFace, b: &WebFace) -> Option<(f64, f64)> {
    let (
        Carrier::Plane { normal: na, .. },
        Carrier::Plane {
            origin: ob,
            normal: nb,
            ..
        },
    ) = (a.region.carrier, b.region.carrier)
    else {
        return None;
    };
    let (ca, cb) = (&a.region.carrier, &b.region.carrier);
    // Depth of B behind a place of A's layout.
    let depth = |uv: [f64; 2]| (ca.at(uv).0 - ob).dot(&nb) / na.dot(&nb);
    let mut corners: Vec<[f64; 2]> = Vec::new();
    let b_sides: Vec<[[f64; 2]; 2]> = b
        .region
        .sides()
        .iter()
        .map(|s| s.map(|uv| ca.uv(cb.at(uv).0)))
        .collect();
    for s in a.region.sides() {
        corners.extend(s); // sides run either way round: take both ends
        for t in &b_sides {
            let (d, e) = (
                [s[1][0] - s[0][0], s[1][1] - s[0][1]],
                [t[1][0] - t[0][0], t[1][1] - t[0][1]],
            );
            let g = [t[0][0] - s[0][0], t[0][1] - s[0][1]];
            let den = d[0] * e[1] - d[1] * e[0];
            if den.abs() < 1e-12 {
                continue; // side by side: their ends are corners already
            }
            let along_s = (g[0] * e[1] - g[1] * e[0]) / den;
            let along_t = (g[0] * d[1] - g[1] * d[0]) / den;
            if (-1e-9..=1.0 + 1e-9).contains(&along_s) && (-1e-9..=1.0 + 1e-9).contains(&along_t) {
                corners.push([s[0][0] + along_s * d[0], s[0][1] + along_s * d[1]]);
            }
        }
    }
    corners.extend(b_sides.iter().flatten());
    let fuzz = a.region.fuzz + b.region.fuzz + 1e-6;
    let (all_a, all_b) = (a.region.all_pieces(), b.region.all_pieces());
    let mut least = f64::INFINITY;
    let mut line = f64::INFINITY;
    for uv in corners {
        let d = depth(uv);
        let on = |f: &WebFace, all: &[u32], at: [f64; 2]| {
            f.region.contains(at) || f.region.edge_near(all, at, 0.0).0 <= fuzz
        };
        let on_b = cb.uv(ca.at(uv).0 - na * d);
        if d >= line || !on(a, &all_a, uv) || !on(b, &all_b, on_b) {
            continue;
        }
        least = least.min(d);
        // The corner itself is on both edges: step off it.
        for step in 0..16 {
            let (s, c) = (step as f64 * std::f64::consts::TAU / 16.0 + 0.1).sin_cos();
            let at = [
                uv[0] + 2.0 * SMALLEST_PIECE * c,
                uv[1] + 2.0 * SMALLEST_PIECE * s,
            ];
            let there = depth(at);
            if there > TOUCH
                && there < line
                && a.region.contains(at)
                && b.region.contains(cb.uv(ca.at(at).0 - na * there))
            {
                line = there;
            }
        }
    }
    (least.is_finite() && line.is_finite()).then_some((least - fuzz, line))
}

/// One pass of the search. Without `known`: is there a line well inside both
/// faces? It stops at the first. With one: how short does a line get,
/// anywhere on them?
fn search(a: &WebFace, b: &WebFace, touch: f64, cut: f64, known: Option<(f64, f64)>) -> Found {
    let (rim, facing) = match known {
        None => (RIM, FACING_LIMIT_DEG.to_radians() - FACING_RIM),
        Some(_) => (0.0, FACING_LIMIT_DEG.to_radians()),
    };
    let [u0, u1, v0, v1] = b.region.bounds;
    let b_radius = match b.region.carrier {
        Carrier::Plane { .. } => f64::INFINITY,
        Carrier::Cylinder { radius, .. } => radius,
    };
    let agree = |line: f64| line - SEARCH_TOL.max(SEARCH_SHARE * line);
    let mut line = known.map(|k| k.0);
    let mut line_slant = known.map_or(0.0, |k| k.1);
    let mut heap = BinaryHeap::new();
    let mut undecided = f64::INFINITY;
    heap.push(Piece {
        at_least: touch,
        middle: [0.5 * (u0 + u1), 0.5 * (v0 + v1)],
        half: [0.5 * (u1 - u0), 0.5 * (v1 - v0)],
        edge_a: Rc::new(a.region.all_pieces()),
        edge_b: Rc::new(b.region.all_pieces()),
    });
    let mut pieces = 0usize;
    let mut left = f64::INFINITY;
    while let Some(piece) = heap.pop() {
        if piece.at_least >= cut || line.is_some_and(|l| piece.at_least >= agree(l)) {
            left = piece.at_least;
            break;
        }
        if pieces >= MOST_PIECES {
            return Found {
                at_least: piece.at_least.min(undecided),
                line,
                slant: line_slant,
                pieces,
                settled: false,
            };
        }
        pieces += 1;
        let r = piece.half[0].hypot(piece.half[1]);
        let (p, nb) = b.region.carrier.at(piece.middle);
        let seen = see(&a.region.carrier, p);
        if seen.depth + r <= touch {
            continue;
        }
        let (foot_moves, way_turns) = match seen.from_axis {
            None => (r, 0.0),
            Some((off, radius)) if off > r => (r * (radius / (off - r)).max(1.0), r / (off - r)),
            Some(_) => (f64::INFINITY, f64::INFINITY),
        };
        let slant = nb.cross(&seen.way).magnitude().atan2(nb.dot(&seen.way));
        let turns = r / b_radius + way_turns;
        if slant - turns > facing {
            continue;
        }
        // Inside the face's edge by this much; negative outside it.
        let inside = |f: &WebFace, among: &[u32], at: [f64; 2], moves: f64| {
            let slack = rim + f.region.fuzz;
            let (off, near) = f.region.edge_near(among, at, moves + slack);
            let deep = if f.region.contains(at) { off } else { -off };
            (deep, deep + moves + f.region.fuzz >= rim, near)
        };
        let (in_b, b_can, edge_b) = inside(b, &piece.edge_b, piece.middle, r);
        if !b_can {
            continue;
        }
        let (in_a, a_can, edge_a) = inside(a, &piece.edge_a, seen.foot, foot_moves);
        if !a_can {
            continue;
        }
        // Along B the depth changes by the sine of the slant.
        let steepest = (slant + turns).min(std::f64::consts::FRAC_PI_2).sin();
        let at_least = (seen.depth - r * steepest).max(piece.at_least).max(touch);
        if in_a > rim + a.region.fuzz
            && in_b > rim + b.region.fuzz
            && slant <= facing
            && seen.depth > touch
        {
            if line.is_none_or(|l| seen.depth < l) {
                line = Some(seen.depth);
                line_slant = slant;
            }
            if known.is_none() || seen.depth <= touching(touch) {
                left = touch;
                break;
            }
        }
        if at_least >= cut || line.is_some_and(|l| at_least >= agree(l)) {
            undecided = undecided.min(at_least);
            continue;
        }
        if r < SMALLEST_PIECE {
            // A piece this small beside the touching line is the faces'
            // meeting edge: real material there has lines ON both faces,
            // and those are found.
            if at_least > touching(touch) {
                undecided = undecided.min(at_least);
            }
            continue;
        }
        let (edge_a, edge_b) = (Rc::new(edge_a), Rc::new(edge_b));
        let k = usize::from(piece.half[0] < piece.half[1]);
        for side in [-0.5, 0.5] {
            let mut middle = piece.middle;
            let mut half = piece.half;
            middle[k] += side * piece.half[k];
            half[k] *= 0.5;
            heap.push(Piece {
                at_least,
                middle,
                half,
                edge_a: Rc::clone(&edge_a),
                edge_b: Rc::clone(&edge_b),
            });
        }
    }
    let at_least = undecided.min(left);
    Found {
        at_least: line.map_or(at_least, |l| at_least.min(l)),
        line,
        slant: line_slant,
        pieces,
        settled: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A strip `x0..x1` by 100 long in y: the flat underside at z = 0, or a
    /// top falling 5 degrees towards +x and 1 above it at x = 10.
    fn strip(face: FaceId, top: bool, x0: f64, x1: f64) -> WebFace {
        let fall = 5f64.to_radians();
        let z = |x: f64| {
            if top {
                1.0 + (10.0 - x) * fall.tan()
            } else {
                0.0
            }
        };
        let normal = if top {
            Vector3::new(fall.sin(), 0.0, fall.cos())
        } else {
            Vector3::new(0.0, 0.0, -1.0)
        };
        let e1 = normal.perpendicular();
        let carrier = Carrier::Plane {
            origin: Point3::new(0.0, 0.0, z(0.0)),
            normal,
            e1,
            e2: normal.cross(&e1),
        };
        let corners =
            [(x0, 0.0), (x1, 0.0), (x1, 100.0), (x0, 100.0)].map(|(x, y)| Point3::new(x, y, z(x)));
        WebFace::new(
            face,
            FaceRegion::polygon(carrier, &corners),
            BTreeSet::new(),
        )
    }

    /// A patch of a round face, `half` radians either way of `middle`
    /// (measured from +x towards the second direction), `lo..hi` along.
    fn round(
        face: FaceId,
        (origin, axis, radius, sign): (Point3, Vector3, f64, f64),
        e1: Vector3,
        (middle, half): (f64, f64),
        (lo, hi): (f64, f64),
    ) -> WebFace {
        let e2 = axis.cross(&e1);
        let carrier = Carrier::Cylinder {
            origin,
            axis,
            radius,
            sign,
            e1,
            e2,
        };
        let at = |a: f64, v: f64| origin + (e1 * a.cos() + e2 * a.sin()) * radius + axis * v;
        let (a, b) = (middle - half, middle + half);
        let region = FaceRegion::polygon(carrier, &[at(a, lo), at(b, lo), at(b, hi), at(a, hi)]);
        WebFace::new(face, region, BTreeSet::new())
    }

    /// A bore running just touching a side face leaves a feather edge: said
    /// so, not called a wall of thickness 0. Further in it is a wall.
    #[test]
    fn f3_a_feather_edge_is_named_and_not_measured() {
        let half_pi = std::f64::consts::FRAC_PI_2;
        for (over, feather) in [(1e-9, true), (0.3, false)] {
            let bore = round(
                2,
                (Point3::new(5.0, 0.0, 5.0 + over), Vector3::Y, 5.0, -1.0),
                Vector3::X,
                (half_pi, 1.0),
                (10.0, 60.0),
            );
            let (pairs, possible) = webs(&[strip(1, false, 0.0, 10.0), bore], f64::INFINITY, 1.6);
            if feather {
                assert!(pairs.is_empty(), "{pairs:?}");
                assert_eq!(possible.len(), 1);
                assert!(possible[0].why.contains("sharp edge"), "{possible:?}");
                assert_eq!(possible[0].at_least, 0.0);
            } else {
                assert_eq!(pairs.len(), 1, "{possible:?}");
                assert!((pairs[0].thickness.value - over).abs() < 1e-9);
            }
        }
    }

    /// A bore of 1 breaking out through a round edge of 1.62: the shortest
    /// line leans at the facing limit, so its length says nothing.
    #[test]
    fn f3_a_line_at_the_facing_limit_is_no_thickness() {
        let o = Point3::new(0.0, 0.0, 0.0);
        let edge = round(
            1,
            (o, Vector3::Y, 1.62, 1.0),
            Vector3::X,
            (-0.8, 0.7),
            (-2.0, 2.0),
        );
        let bore = round(
            2,
            (o, Vector3::Z, 1.0, -1.0),
            Vector3::X,
            (0.0, 0.5),
            (0.2, 1.27),
        );
        let (pairs, possible) = webs(&[edge, bore], f64::INFINITY, 1.6);
        assert!(pairs.is_empty(), "{pairs:?}");
        assert_eq!(possible.len(), 1);
        assert!(possible[0].why.contains("slant"), "{possible:?}");
        assert!(possible[0].at_least < 0.21);
    }

    /// A bore of 5 square through a round edge of 6, 0.5 deep at the deepest:
    /// the edge curves in from there, so 0.5 is the most the wall has, never
    /// its measured thickness.
    #[test]
    fn f2_a_bore_across_a_round_edge_is_known_only_from_above() {
        let edge = round(
            1,
            (Point3::new(0.0, 0.0, 0.0), Vector3::Y, 6.0, 1.0),
            Vector3::X,
            (0.0, 0.5),
            (-9.0, 9.0),
        );
        let bore = round(
            2,
            (Point3::new(0.5, 0.0, 0.0), Vector3::Z, 5.0, -1.0),
            Vector3::X,
            (0.0, 0.5),
            (-2.0, 2.0),
        );
        let (pairs, possible) = webs(&[edge, bore], f64::INFINITY, 1.6);
        assert_eq!(pairs.len(), 1, "{possible:?}");
        let value = &pairs[0].thickness;
        assert!((value.value - 0.5).abs() < 1e-9, "{value:?}");
        let bound = value.bound.unwrap_or_else(|| panic!("{value:?}"));
        assert!(bound.lo <= 0.0 && bound.hi >= 0.5, "{bound:?}");
    }

    /// A hollow round running into an outside round of 0.25 at one point: the
    /// 0.5 across the outside round, to a far side that is not there, is no
    /// wall.
    #[test]
    fn f3_the_far_side_of_a_round_is_no_wall() {
        for (axis, along) in [(Vector3::Y, (-2.0, 2.0)), (Vector3::Z, (-2.0, 2.0))] {
            let hollow = round(
                9,
                (Point3::new(0.0, 0.0, 0.0), Vector3::Z, 0.25, -1.0),
                Vector3::X,
                (0.0, 0.5),
                (-2.0, 2.0),
            );
            let outside = round(
                14,
                (Point3::new(0.5, 0.0, 0.0), axis, 0.25, 1.0),
                Vector3::X * -1.0,
                (0.0, 0.5),
                along,
            );
            let (pairs, _) = webs(&[hollow, outside], f64::INFINITY, 1.6);
            assert!(pairs.is_empty(), "{pairs:?}");
        }
    }

    /// A triangle's thinnest corner is the END of both sides that meet there:
    /// sides run either way in a B-Rep, and no corner may be missed.
    #[test]
    fn f3_the_thinnest_corner_is_found_whichever_way_the_sides_run() {
        let low = strip(1, false, 0.0, 10.0);
        let at = |x: f64, y: f64| Point3::new(x, y, 0.0);
        let (tip, one, two) = (at(10.0, 50.0), at(0.0, 0.0), at(0.0, 100.0));
        let sides = [[one, tip], [two, tip], [one, two]];
        let region = FaceRegion::from_sides(low.region.carrier, &sides);
        let triangle = WebFace::new(1, region, BTreeSet::new());
        let found = shortest_line(&triangle, &strip(2, true, -5.0, 15.0), TOUCH, f64::INFINITY);
        let line = found.line.unwrap_or(f64::NAN);
        assert!((1.0..1.003).contains(&line), "line {line}");
        assert!(found.at_least <= 1.0 + 1e-9, "bound {}", found.at_least);
    }

    /// One face ends exactly where the other begins (square to the falling
    /// top, 1 mm up, that is 0.087 further on): no wall, and settled, not
    /// refused.
    #[test]
    fn f3_faces_opposite_only_along_a_line_hold_no_wall() {
        let (s, c) = 5f64.to_radians().sin_cos();
        let (pairs, possible) = webs(
            &[
                strip(1, false, 0.0, 10.0),
                strip(2, true, 10.0 + s * c, 20.0),
            ],
            f64::INFINITY,
            1.6,
        );
        assert!(pairs.is_empty(), "{pairs:?}");
        assert!(possible.is_empty(), "{possible:?}");
    }

    /// The thinnest place runs along a 100 mm edge: the search must still
    /// close on it, with few pieces.
    #[test]
    fn f3_a_long_thin_edge_is_closed_quickly() {
        let (low, high) = (strip(1, false, 0.0, 10.0), strip(2, true, 5.0, 15.0));
        let found = shortest_line(&low, &high, TOUCH, f64::INFINITY);
        let line = found.line.unwrap_or(f64::NAN);
        assert!(found.settled, "{} pieces", found.pieces);
        assert!(found.pieces < 1_000, "{} pieces", found.pieces);
        assert!((1.0..1.001).contains(&line), "line {line}");
        assert!(
            found.at_least <= 1.0 + 1e-9 && found.at_least > 0.998,
            "bound {}",
            found.at_least
        );
    }
}
