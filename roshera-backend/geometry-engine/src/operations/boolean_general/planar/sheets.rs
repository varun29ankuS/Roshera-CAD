//! Freeform faces cut by planes, cylinders, cones and spheres, and walls swept straight by
//! those and by each other: the faces [`super::whole::take`] finds not
//! clear of the other operand, carried through the stages beside the faces
//! the pipeline reads itself.
//!
//! A sheet's edges are read and split as any other's, and its intersection
//! curves are proved ([`intersect_carriers`]). What differs is where its
//! regions are drawn (in the patch's own parameters, [`SheetGeo`]) and how a
//! region is measured (as the finished solid is, [`measure_region`]). What a
//! drawing in chords cannot tell is refused, not guessed.

use super::*;
use crate::operations::boolean_general::carrier::Carrier;
use crate::operations::boolean_general::extruded::Traced;
use crate::operations::boolean_general::sheet_draw::{SheetGeo, Trimmed};
use crate::operations::boolean_general::sheet_measure::{measure_region, Cut};
use crate::operations::boolean_general::ssi::solve::intersect_carriers;
use crate::operations::boolean_general::whole::{cuts_a_sheet, passes, room_beside, Sheeted};
use std::sync::Arc;

/// A face either kind of pair is made of: one the pipeline reads, or a sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Member {
    Face(usize),
    Sheet(usize),
}

/// A freeform face something cuts.
pub(super) struct SheetFace {
    pub of: Sheeted,
    /// Its loops along the pieces of its edges.
    pub boundary: Vec<Vec<Half>>,
    pub cuts: BTreeSet<usize>,
    /// Its boundary drawn, then its cuts with it.
    geo: Option<Arc<SheetGeo>>,
}

impl SheetFace {
    pub(super) fn new(of: Sheeted) -> Self {
        SheetFace {
            of,
            boundary: Vec::new(),
            cuts: BTreeSet::new(),
            geo: None,
        }
    }

    pub(super) fn side(&self) -> usize {
        self.of.face.side
    }

    pub(super) fn id(&self) -> FaceId {
        self.of.face.id
    }

    pub(super) fn bbox(&self) -> (Point3, Point3) {
        self.of.face.bbox
    }

    fn geo(&self) -> Result<&SheetGeo> {
        self.geo
            .as_deref()
            .ok_or(GeneralBooleanError::Arrangement("a sheet is not drawn"))
    }

    /// `p`'s parameters, where it lies on the patch or a little past its end.
    fn foot(&self, p: Point3, within: f64) -> Option<Vector2> {
        let sheet = &self.of.sheet;
        super::super::sheet_draw::foot(sheet, p, None, within)
    }

    /// How far `p`, a point of one of its edges, stands off it; nothing where
    /// that is past what the edge `declared`.
    pub(super) fn off(&self, p: Point3, declared: f64) -> f64 {
        self.foot(p, declared.max(tol::LINEAR))
            .map_or(0.0, |uv| self.of.sheet.point(uv).distance(&p))
    }

    /// Its outward unit normal at its point `p`.
    fn outward(&self, p: Point3) -> Option<Vector3> {
        self.outward_near(p, tol::BAND)
    }

    /// Its outward unit normal beside `p`, which may stand `within` off it.
    pub(super) fn outward_near(&self, p: Point3, within: f64) -> Option<Vector3> {
        let uv = self.foot(p, within)?;
        let n = self.of.sheet.local(p, uv)?.grad;
        Some(if self.of.reversed { -n } else { n })
    }

    /// Where `p` lies, read in the drawing of its boundary; `None` where the
    /// drawing's chords do not tell.
    fn locate(&self, p: Point3) -> Result<Option<Where>> {
        let Some(uv) = self.foot(p, tol::BAND) else {
            return Ok(Some(Where::Outside));
        };
        let geo = self.geo()?;
        let q = geo.place(uv);
        // How long a step in each parameter is here.
        let (_, du, dv) =
            crate::operations::boolean_general::carrier::Patch::jet(self.of.sheet.as_ref(), uv);
        let size = geo.size(uv, du, dv);
        Ok(geo.holds(&self.boundary, q, size, 0.0).map(|inside| {
            if inside {
                Where::Inside(uv)
            } else {
                Where::Outside
            }
        }))
    }
}

impl SheetFace {
    /// The part of it inside `loops`, as a ray meets it.
    pub(super) fn trimmed(&self, loops: &[Vec<Half>]) -> Option<Trimmed> {
        Some(Trimmed {
            sheet: self.of.sheet.clone(),
            geo: self.geo.clone()?,
            loops: loops.to_vec(),
            apart: self.of.stands.values().copied().fold(tol::LINEAR, f64::max),
        })
    }
}

impl Traced {
    fn branches(self) -> impl Iterator<Item = Branch> {
        self.curves.into_iter().map(|(curve, range)| Branch {
            closed: matches!(curve, BranchCurve::Circle(_)),
            curve,
            range,
        })
    }
}

/// Where an edge of the other operand passes through a sheet.
pub(super) struct Pass {
    pub at: Point3,
    /// Its side and the edge.
    pub edge: (usize, u32),
    pub declared: f64,
    pub sheet: usize,
    /// The sheet's normal there.
    pub across: Vector3,
}

impl<'m> Work<'m> {
    /// Every [`Pass`], those on what is left of a patch past its face too: a
    /// point no cut runs to is dropped from a straight edge again.
    pub(super) fn sheet_passes(&self) -> Result<Vec<Pass>> {
        let mut out = Vec::new();
        for (s, f) in self.sheets.iter().enumerate() {
            let side = 1 - f.side();
            let room = room_beside(&f.of.stands);
            let reach = padded(f.bbox(), room);
            for (&eid, oe) in &self.edges[side] {
                // It meets the patch's border, if anything: an edge of a face.
                if f.of.shares.edges.contains(&eid) {
                    continue;
                }
                let near = padded(oe.bbox, room);
                let told = oe.straight || f.of.swept.is_some();
                if !overlap(&near, &reach) || f.of.sheet.stays_out(&near) {
                    continue;
                }
                let end = |k: usize, v: usize| oe.loose[k].or_else(|| self.pool.point(v));
                let (Some(a), Some(b)) = (end(0, oe.ends.0), end(1, oe.ends.1)) else {
                    continue;
                };
                // `take` proved as much of every edge this near.
                let found = passes(
                    (f.of.sheet.as_ref(), f.of.swept.as_ref()),
                    (oe.curve, oe.range),
                    oe.straight.then_some((a, b)),
                    room,
                );
                let Some(found) = found else {
                    if !told {
                        continue;
                    }
                    return Err(GeneralBooleanError::UnsupportedCurve { edge: eid });
                };
                for at in found {
                    let Some(across) = f.outward_near(at, tol::BAND) else {
                        return Err(GeneralBooleanError::UnsupportedCurve { edge: eid });
                    };
                    out.push(Pass {
                        at,
                        edge: (side, eid),
                        declared: oe.tol,
                        sheet: s,
                        across,
                    });
                }
            }
        }
        Ok(out)
    }

    pub(super) fn unsplit_sheet(&self, s: usize, what: &'static str) -> GeneralBooleanError {
        GeneralBooleanError::Split {
            solid: self.solids[self.sheets[s].side()],
            face: self.sheets[s].id(),
            what,
        }
    }

    /// Stage 3 for the sheets: each with every face of the other operand near
    /// it.
    #[allow(clippy::type_complexity)] // Reason: one use, the two lists `face_curves` fills.
    pub(super) fn sheet_curves(&self) -> Result<(Vec<Branch>, Vec<(Member, Member)>, bool)> {
        let (mut branches, mut pairs, mut near) = (Vec::new(), Vec::new(), false);
        for (s, f) in self.sheets.iter().enumerate() {
            let bbox = padded(f.bbox(), tol::LINEAR);
            for g in self.sides(1 - f.side()) {
                let face = &self.faces[g];
                if !overlap(&bbox, &padded(face.bbox, tol::LINEAR)) {
                    continue;
                }
                if f.of.shares.faces.contains(&face.id) {
                    near = true;
                    continue;
                }
                // `take` lets nothing else this near.
                let turned = f.of.turned.as_ref();
                if !(cuts_a_sheet(&face.surface)
                    || turned.is_some_and(|w| w.shares_its_axis(&face.surface)))
                {
                    return Err(GeneralBooleanError::UnsupportedPair {
                        a: "freeform",
                        b: face.surface.kind(),
                    });
                }
                let traced = match (&f.of.swept, &f.of.turned) {
                    (Some(w), _) => w.meets(&face.surface)?,
                    (None, Some(w)) => w.meets(&face.surface)?,
                    (None, None) => None,
                };
                if let Some(traced) = traced {
                    for b in traced.branches() {
                        branches.push(b);
                        pairs.push((Member::Sheet(s), Member::Face(g)));
                    }
                    continue;
                }
                let own: Arc<dyn Carrier> = f.of.sheet.clone();
                let cutter: Arc<dyn Carrier> = Arc::new(face.surface);
                let found = intersect_carriers(f.of.sheet.as_ref(), &own, &cutter, bbox.0, bbox.1)?;
                if !(found.touching.is_empty() && found.nodes.is_empty()) {
                    return Err(GeneralBooleanError::UnsupportedContact(format!(
                        "a {} touches a freeform face",
                        face.surface.kind()
                    )));
                }
                near |= found.near;
                for b in found.branches {
                    branches.push(Branch {
                        range: b.domain(),
                        closed: b.is_closed(),
                        curve: BranchCurve::Solved(Box::new(b)),
                    });
                    pairs.push((Member::Sheet(s), Member::Face(g)));
                }
            }
            for (r, g) in self.sheets.iter().enumerate().skip(s + 1) {
                if g.side() == f.side() || !overlap(&bbox, &padded(g.bbox(), tol::LINEAR)) {
                    continue;
                }
                let refused = || GeneralBooleanError::UnsupportedPair {
                    a: "freeform",
                    b: "freeform",
                };
                let (Some(w), Some(o)) = (&f.of.swept, &g.of.swept) else {
                    return Err(refused());
                };
                if !w.beside(o) {
                    return Err(refused());
                }
                for b in w.crossed_by(o)?.ok_or_else(refused)?.branches() {
                    branches.push(b);
                    pairs.push((Member::Sheet(s), Member::Sheet(r)));
                }
            }
        }
        Ok((branches, pairs, near))
    }

    /// Draws sheet `s` with its boundary and `cuts`.
    fn drawn(&self, s: usize, cuts: &BTreeSet<usize>) -> Result<SheetGeo> {
        let f = &self.sheets[s];
        let pieces: BTreeSet<usize> = f
            .boundary
            .iter()
            .flatten()
            .map(|h| h.piece)
            .chain(cuts.iter().copied())
            .collect();
        let mut all = Vec::with_capacity(pieces.len());
        for p in pieces {
            let (a, b) = self
                .ends(p)
                .ok_or_else(|| self.unsplit_sheet(s, "a piece on it has no ends"))?;
            all.push((p, &self.shapes[p], [self.point(a), self.point(b)]));
        }
        SheetGeo::new(&f.of.sheet, f.of.reversed, all)
            .map_err(|_| self.unsplit_sheet(s, "an edge or a cut is not found on it"))
    }

    /// Stage 5's inputs for the sheets, before the cuts are shared out.
    pub(super) fn sheet_boundaries(&mut self) -> Result<()> {
        for s in 0..self.sheets.len() {
            let f = &self.sheets[s].of.face;
            self.sheets[s].boundary = self.loop_halves(f.side, &f.loops)?;
            self.sheets[s].geo = Some(Arc::new(self.drawn(s, &BTreeSet::new())?));
        }
        Ok(())
    }

    /// Gives sheet `s` its cuts. A cut that ends where nothing else on the
    /// face does has lost its other half: refused, where the split would drop
    /// it.
    pub(super) fn cut_sheet(&mut self, s: usize, mut cuts: BTreeSet<usize>) -> Result<()> {
        let mut at: BTreeMap<usize, usize> = BTreeMap::new();
        for h in self.sheets[s].boundary.iter().flatten() {
            cuts.remove(&h.piece);
            *at.entry(h.from).or_default() += 1;
            *at.entry(h.to).or_default() += 1;
        }
        let ends: Vec<(usize, usize)> = cuts.iter().filter_map(|&p| self.ends(p)).collect();
        for &(a, b) in &ends {
            *at.entry(a).or_default() += 1;
            *at.entry(b).or_default() += 1;
        }
        if ends.iter().any(|(a, b)| at[a] < 2 || at[b] < 2) {
            return Err(self.unsplit_sheet(s, "a cut ends inside it"));
        }
        self.sheets[s].geo = Some(Arc::new(self.drawn(s, &cuts)?));
        self.sheets[s].cuts = cuts;
        Ok(())
    }

    /// Where the middle of piece `p` lies on `m`.
    pub(super) fn locate_on(&self, m: Member, p: usize) -> Result<Where> {
        match m {
            Member::Face(f) => Ok(self.locate_piece(f, p)),
            Member::Sheet(s) => {
                let Some(mid) = self.piece_mid(p) else {
                    return Ok(Where::Outside);
                };
                // A piece of its own edge, which a cut may run along.
                let own = self.sheets[s].boundary.iter().flatten();
                if own.into_iter().any(|h| h.piece == p) {
                    return Ok(Where::Boundary);
                }
                self.sheets[s]
                    .locate(mid)?
                    .ok_or_else(|| self.unsplit_sheet(s, "a cut runs too near its edge to tell"))
            }
        }
    }

    pub(super) fn outward_on(&self, m: Member, p: Point3) -> Option<Vector3> {
        match m {
            Member::Face(f) => Some(self.faces[f].outward_at(p)),
            Member::Sheet(s) => self.sheets[s].outward(p),
        }
    }

    /// Stage 5 on every sheet.
    pub(super) fn sheet_regions(&self) -> Result<Vec<Vec<Region>>> {
        (0..self.sheets.len())
            .map(|s| {
                let f = &self.sheets[s];
                let cuts = f
                    .cuts
                    .iter()
                    .filter_map(|&p| {
                        let (from, to) = self.ends(p)?;
                        Some(Half {
                            piece: p,
                            from,
                            to,
                            fwd: true,
                        })
                    })
                    .collect();
                arrange::split_on(f.geo()?, f.boundary.clone(), cuts, false)
                    .map(|(regions, _)| regions)
                    .map_err(|e| self.unsplit_sheet(s, e.what()))
            })
            .collect()
    }

    /// Points inside a region of sheet `s`, the farthest from its loops first.
    fn sheet_probes(&self, s: usize, region: &Region) -> Result<Vec<Point3>> {
        let f = &self.sheets[s];
        let geo = f.geo()?;
        let polys: Vec<Vec<Vector2>> = region
            .iter()
            .map(|l| arrange::loop_polygon(geo, l))
            .collect();
        Ok(arrange::interior_points(&polys)
            .into_iter()
            .chain(arrange::spread_points(&polys))
            .take(PROBES)
            .map(|(q, _)| f.of.sheet.point(geo.params(q)))
            .collect())
    }

    /// Stage 6 on a region of sheet `s`: its class, where one of its cuts or
    /// a ray decides it, and a point inside it.
    pub(super) fn sheet_class(
        &self,
        s: usize,
        region: &Region,
        reach: &(Point3, Point3),
        other: &[RayFace],
    ) -> Result<(Option<Class>, Point3)> {
        let f = &self.sheets[s];
        let probes = self.sheet_probes(s, region)?;
        let Some(&inside) = probes.first() else {
            return Err(GeneralBooleanError::Undecided { face: f.id() });
        };
        if !overlap(&padded(f.bbox(), tol::LINEAR), reach) {
            return Ok((Some(Class::Out), inside));
        }
        let within = self
            .local_class(Member::Sheet(s), region)
            .map(|i| (i, inside))
            .or_else(|| {
                probes
                    .iter()
                    .find_map(|&p| classify::contains(other, p).map(|i| (i, p)))
            });
        Ok(match within {
            Some((true, p)) => (Some(Class::In), p),
            Some((false, p)) => (Some(Class::Out), p),
            None => (None, inside),
        })
    }

    /// A region of sheet `s` as the result takes it.
    pub(super) fn kept_sheet(&self, s: usize, region: &Region, inside: Point3) -> Result<KeptFace> {
        let f = &self.sheets[s];
        let mut out = self.kept_whole(&f.of.face);
        // Its loops as they were split: an edge it shares with a face that is
        // cut is a piece like any other, and not one kept with the face.
        out.loops = region.clone();
        let ray = f.trimmed(region).map(Arc::new);
        if f.cuts.is_empty() {
            if let Some(whole) = &mut out.whole {
                whole.ray = ray;
            }
            return Ok(out);
        }
        let share = measure_region(
            &Cut {
                face: f.id(),
                surface: f.of.surface.as_ref(),
                reversed: f.of.reversed,
                shapes: &self.shapes,
                points: self.pool_points(),
            },
            region,
            (f.bbox().0 + f.bbox().1) * 0.5,
            self.scale,
        )?;
        out.inside = inside;
        out.origin = inside;
        for part in &mut out.parts {
            part.cut = true;
            part.centre = loop_centre(region, |v| self.point(v));
        }
        out.whole = Some(Whole {
            share,
            bbox: f.bbox(),
            cut: true,
            ray,
        });
        Ok(out)
    }
}
