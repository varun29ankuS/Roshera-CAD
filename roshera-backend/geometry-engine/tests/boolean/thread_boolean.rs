//! Threads through the general boolean: a swept ridge cut to length and joined
//! to its shank, bores and rods along its axis, plates across it. Every volume
//! is held to a closed form or to the balance of the three results.

use std::f64::consts::{PI, TAU};

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general::{boolean, GeneralBooleanError};
use geometry_engine::operations::deep_clone::deep_clone_solid;
use geometry_engine::operations::extrude::{ProfileLoop, ProfileRegion};
use geometry_engine::operations::revolve::revolve_profile_regions_strict;
use geometry_engine::operations::thread::{helical_sweep, ThreadSpec};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::point::{classify_points, PointClass};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

fn rod(m: &mut BRepModel, r: f64, z: f64, h: f64) -> u32 {
    solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, z), Vector3::Z, r, h)
            .expect("rod"),
    )
}

/// The corners `(ρ, z)`, turned about z.
fn turned(m: &mut BRepModel, corners: &[[f64; 2]]) -> u32 {
    let edges = (0..corners.len())
        .map(|i| ProfileEdge::Line {
            start: corners[i],
            end: corners[(i + 1) % corners.len()],
        })
        .collect();
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(edges),
        holes: Vec::new(),
    };
    revolve_profile_regions_strict(
        m,
        Point3::ZERO,
        Vector3::X,
        Vector3::Z,
        &[region],
        [0.0, 0.0],
        [0.0, 1.0],
        TAU,
        32,
        Tolerance::from_distance(1e-7),
    )
    .expect("turned")
}

fn volume(m: &mut BRepModel, s: u32) -> f64 {
    m.mass_properties_for(s).expect("measured").volume
}

fn sound(m: &mut BRepModel, s: u32, what: &str) {
    let c = m.certify_solid(s);
    assert!(
        c.brep_valid
            && c.watertight
            && c.manifold
            && c.oriented
            && c.shells_outward
            && c.self_intersection_free
            && c.topology.consistent.is_sound(),
        "{what}: {c:?}"
    );
}

fn op(m: &mut BRepModel, a: u32, b: u32, op: BooleanOp) -> Result<u32, GeneralBooleanError> {
    let a = deep_clone_solid(m, a, None).expect("copied");
    let b = deep_clone_solid(m, b, None).expect("copied");
    boolean(m, a, b, op, BooleanOptions::default())
}

/// A ridge of a 60° thread standing on a shank.
#[derive(Clone, Copy)]
struct Bolt {
    major: f64,
    minor: f64,
    pitch: f64,
    /// Where the shank ends and the run-out cone begins, and its length.
    top: f64,
    runout: f64,
    len: f64,
    /// The heights the ridge is cut to.
    lo: f64,
    hi: f64,
    turns: f64,
}

impl Bolt {
    fn rise(&self) -> f64 {
        self.pitch / TAU
    }

    /// The ridge's half width at `ρ`: `P/16` at the crest, 30° flanks.
    fn half(&self, rho: f64) -> f64 {
        self.pitch / 16.0 + (self.major - rho) / 3f64.sqrt()
    }

    fn ridge(&self) -> ThreadSpec {
        let foot = self.minor - self.pitch / 10.0;
        let mid = self.lo - self.pitch;
        ThreadSpec {
            origin: Point3::ZERO,
            axis: Vector3::Z,
            out: Vector3::X,
            profile: vec![
                [foot, mid - self.half(foot)],
                [self.major, mid - self.half(self.major)],
                [self.major, mid + self.half(self.major)],
                [foot, mid + self.half(foot)],
            ],
            rise: self.rise(),
            from: 0.0,
            to: self.turns * TAU,
        }
    }

    fn shank(&self, m: &mut BRepModel) -> u32 {
        turned(
            m,
            &[
                [0.0, 0.0],
                [self.major, 0.0],
                [self.major, self.top],
                [self.minor, self.top + self.runout],
                [self.minor, self.len],
                [0.0, self.len],
            ],
        )
    }

    fn shank_volume(&self) -> f64 {
        let (r, s) = (self.major, self.minor);
        PI * (r * r * self.top
            + (r * r + r * s + s * s) / 3.0 * self.runout
            + s * s * (self.len - self.top - self.runout))
    }

    /// The ridge between `lo` and `hi`, out from `from`: `∫ ρ·2·half·Δz/rise dρ`,
    /// `Δz` the height of it at `ρ` clear of the shank where `clear`. Cubic in
    /// `ρ` between breaks: Simpson's rule is exact.
    fn ridge_volume(&self, from: f64, clear: bool) -> f64 {
        let cone =
            |rho: f64| self.top + (self.major - rho) / (self.major - self.minor) * self.runout;
        let from_z = |rho: f64| {
            if clear {
                cone(rho).max(self.lo)
            } else {
                self.lo
            }
        };
        let f = |rho: f64| rho * 2.0 * self.half(rho) * (self.hi - from_z(rho)) / self.rise();
        let turn = self.major - (self.lo - self.top) / self.runout * (self.major - self.minor);
        let mut cuts = vec![from, self.major];
        if clear && turn > from && turn < self.major {
            cuts.insert(1, turn);
        }
        cuts.windows(2)
            .map(|w| (w[1] - w[0]) / 6.0 * (f(w[0]) + 4.0 * f(0.5 * (w[0] + w[1])) + f(w[1])))
            .sum()
    }

    fn cut_ridge(&self, m: &mut BRepModel) -> u32 {
        let ridge = helical_sweep(m, &self.ridge()).expect("ridge");
        let clip = rod(m, self.major + 1.0, self.lo, self.hi - self.lo);
        op(m, ridge, clip, BooleanOp::Intersection).expect("cut to length")
    }
}

fn m8() -> Bolt {
    Bolt {
        major: 4.0,
        minor: 4.0 - 1.25 * 0.541_265_877_365_273_8,
        pitch: 1.25,
        top: 7.5,
        runout: 3.125,
        len: 18.125,
        lo: 7.5,
        hi: 15.625,
        turns: 8.5,
    }
}

fn close(is: f64, should: f64, what: &str) {
    assert!(
        (is - should).abs() < 1e-7 * should.abs().max(1.0),
        "{what}: {is} against {should}"
    );
}

#[test]
fn a_ridge_is_cut_to_length() {
    for turns in [3.0, 8.5] {
        let mut b = m8();
        b.turns = turns;
        b.hi = b.lo + (turns - 2.0) * b.pitch;
        let mut m = BRepModel::new();
        let cut = b.cut_ridge(&mut m);
        sound(&mut m, cut, "cut ridge");
        let foot = b.minor - b.pitch / 10.0;
        close(
            volume(&mut m, cut),
            b.ridge_volume(foot, false),
            &format!("{turns} turns"),
        );
    }
}

#[test]
fn a_ridge_joins_its_shank_and_runs_out_on_a_cone() {
    // From the end of the shank; its crest on the shank's own cylinder for a
    // turn first; and from half way down the cone.
    for (what, lo, turns) in [
        ("from the cone's start", 7.5, 8.5),
        ("along the shank", 6.25, 9.5),
        ("from the cone's middle", 8.2, 8.5),
    ] {
        let b = Bolt { lo, turns, ..m8() };
        let mut m = BRepModel::new();
        let ridge = b.cut_ridge(&mut m);
        let shank = b.shank(&mut m);
        let bolt =
            op(&mut m, shank, ridge, BooleanOp::Union).unwrap_or_else(|e| panic!("{what}: {e}"));
        sound(&mut m, bolt, what);
        close(
            volume(&mut m, bolt),
            b.shank_volume() + b.ridge_volume(b.minor, true),
            what,
        );
        // In the ridge over the root, between two turns, and in the core.
        let z = 13.0;
        let rho = 0.5 * (b.major + b.minor);
        let on = (z - (b.lo - b.pitch)) / b.rise();
        let at = |a: f64| Point3::new(rho * a.cos(), rho * a.sin(), z);
        assert_eq!(
            classify_points(
                &m,
                bolt,
                &[at(on), at(on + PI), Point3::new(1.0, 1.0, z)],
                1e-7
            ),
            [PointClass::Inside, PointClass::Outside, PointClass::Inside],
            "{what}"
        );
    }
}

/// Coarse threads as well as fine, of either hand and of two starts: a rise a
/// large part of the radius makes a flank steep. And of whole numbers of
/// turns, where samples spread over all of them fall on one angle.
#[test]
fn a_thread_of_any_pitch_and_turns_is_cut_and_joined() {
    for (major, pitch, lead, turns) in [
        (3.0, 2.5, 2.5, 5.2),
        (8.2, 2.5, 5.0, 5.2),
        (4.0, 2.5, -5.0, 5.2),
        (4.0, 1.25, 1.25, 4.0),
        (4.0, 1.25, 1.25, 6.0),
        (4.0, 1.25, -1.25, 8.0),
        (4.0, 1.25, 1.25, 10.0),
    ] {
        let deep = 0.541_265_877_365 * pitch;
        let foot = major - 1.1 * deep;
        let half = |rho: f64| pitch / 16.0 + (major - rho) / 3f64.sqrt();
        let spec = ThreadSpec {
            origin: Point3::ZERO,
            axis: Vector3::Z,
            out: Vector3::X,
            profile: vec![
                [foot, -half(foot)],
                [major, -half(major)],
                [major, half(major)],
                [foot, half(foot)],
            ],
            rise: lead / TAU,
            from: 0.0,
            to: turns * TAU,
        };
        let mut m = BRepModel::new();
        let ridge = helical_sweep(&mut m, &spec).expect("ridge");
        let core = rod(&mut m, major - deep, -40.0, 80.0);
        let (r, c) = (volume(&mut m, ridge), volume(&mut m, core));
        let what = format!("{major} by {lead}, {turns} turns");
        let joined = op(&mut m, core, ridge, BooleanOp::Union)
            .unwrap_or_else(|e| panic!("{what} joined: {e}"));
        let shared = op(&mut m, core, ridge, BooleanOp::Intersection)
            .unwrap_or_else(|e| panic!("{what} shared: {e}"));
        sound(&mut m, joined, &what);
        // What of the ridge is within the core: `∫ ρ·w(ρ)·angle dρ`, a cubic.
        let f = |rho: f64| rho * 2.0 * half(rho) * turns * TAU;
        let (a, b) = (foot, major - deep);
        let within = (b - a) / 6.0 * (f(a) + 4.0 * f(0.5 * (a + b)) + f(b));
        close(volume(&mut m, shared), within, &what);
        close(volume(&mut m, joined), r + c - within, &what);
    }
}

/// A V-profile's corners, `up` higher.
fn vee(up: f64) -> Vec<[f64; 2]> {
    vec![
        [3.2, up],
        [4.0, 0.45 + up],
        [4.0, 0.6 + up],
        [3.2, 1.05 + up],
    ]
}

fn vee_ridge(up: f64, from: f64, turns: f64) -> ThreadSpec {
    ThreadSpec {
        origin: Point3::ZERO,
        axis: Vector3::Z,
        out: Vector3::X,
        profile: vee(up),
        rise: 1.25 / TAU,
        from,
        to: from + turns * TAU,
    }
}

/// Two ridges of one pitch about one axis, the one `up` higher than the other:
/// what they share is the sweep of what their profiles share, over the turns
/// both have. Raised by more than a pitch, each flank meets the other's on
/// another turn than its own.
#[test]
fn two_threads_about_one_axis_share_what_their_profiles_do() {
    // Both flanks lean alike either side of the middle: the profiles share the
    // same shape cut down by `off`, and `ρ·w(ρ)` of it is integrated.
    let shared = |off: f64| {
        let w = |rho: f64| {
            let lean = 0.45 / 0.8;
            let z = (rho - 3.2) * lean;
            (1.05 - z - (z + off)).max(0.0)
        };
        // A cubic up to where it closes to nothing, or to the crest.
        let end = (3.2 + (1.05 - off) / (2.0 * 0.45 / 0.8)).min(4.0);
        let f = |rho: f64| rho * w(rho);
        (end - 3.2) / 6.0 * (f(3.2) + 4.0 * f(0.5 * (3.2 + end)) + f(end))
    };
    for (up, on) in [(0.2, 0.0), (0.45, 0.0), (1.25 + 0.2, 1.0), (2.5 - 0.3, 2.0)] {
        let mut m = BRepModel::new();
        let low = helical_sweep(&mut m, &vee_ridge(0.0, 0.0, 3.0)).expect("low");
        let high = helical_sweep(&mut m, &vee_ridge(up, 0.0, 3.0)).expect("high");
        let (a, b) = (volume(&mut m, low), volume(&mut m, high));
        // The higher one's neighbours below and above, a pitch apart.
        let mut should = 0.0;
        for turn in 0..3 {
            let off = (up - 1.25 * f64::from(turn)).abs();
            if off < 1.05 {
                should += shared(off) * (3.0 - f64::from(turn)) * TAU;
            }
        }
        let what = format!("raised {up}, {on} turns on");
        let both = op(&mut m, low, high, BooleanOp::Intersection)
            .unwrap_or_else(|e| panic!("{what} shared: {e}"));
        close(volume(&mut m, both), should, &what);
        sound(&mut m, both, &what);
        let joined = op(&mut m, low, high, BooleanOp::Union)
            .unwrap_or_else(|e| panic!("{what} joined: {e}"));
        close(volume(&mut m, joined), a + b - should, &what);
        let left = op(&mut m, low, high, BooleanOp::Difference)
            .unwrap_or_else(|e| panic!("{what} cut: {e}"));
        close(volume(&mut m, left), a - should, &what);
    }
}

/// One ridge on another is the same ridge, and so are the turns two share a
/// whole pitch apart. A hair off, the two are neither one nor clear of each
/// other: refused, never taken for one.
#[test]
fn a_thread_a_hair_off_another_is_refused() {
    let mut m = BRepModel::new();
    let low = helical_sweep(&mut m, &vee_ridge(0.0, 0.0, 3.0)).expect("low");
    let a = volume(&mut m, low);
    for (up, shared) in [(0.0, 3.0), (1.25, 2.0)] {
        let high = helical_sweep(&mut m, &vee_ridge(up, 0.0, 3.0)).expect("high");
        let both = op(&mut m, low, high, BooleanOp::Intersection).expect("shared");
        close(
            volume(&mut m, both),
            a * shared / 3.0,
            &format!("raised {up}"),
        );
    }
    for up in [1e-6, 1.25 - 1e-6] {
        let high = helical_sweep(&mut m, &vee_ridge(up, 0.0, 3.0)).expect("high");
        for o in [BooleanOp::Intersection, BooleanOp::Union] {
            let why = op(&mut m, low, high, o).expect_err("refused").to_string();
            assert!(why.contains("a hair off"), "raised {up}: {why}");
        }
    }
}

/// A long thread turned down along its upper half: each flank has its crest in
/// two edges and its root in one. What is left and what came off make the whole.
#[test]
fn a_long_thread_turned_down_half_way_keeps_its_volume() {
    let turns = 32.0;
    let mut m = BRepModel::new();
    let ridge = helical_sweep(&mut m, &vee_ridge(0.0, 0.0, turns)).expect("ridge");
    let all = volume(&mut m, ridge);
    let half = 0.5 * turns * 1.25 + 0.3;
    let tube = turned(
        &mut m,
        &[[3.7, half], [5.0, half], [5.0, 60.0], [3.7, 60.0]],
    );
    let left = op(&mut m, ridge, tube, BooleanOp::Difference).expect("turned down");
    let off = op(&mut m, ridge, tube, BooleanOp::Intersection).expect("what came off");
    let (left, off) = (volume(&mut m, left), volume(&mut m, off));
    assert!(off > 0.05 * all, "{off} of {all}");
    close(left + off, all, "both halves");
}

/// A plane that holds the axis cuts every turn twice, along straight lines:
/// half of each whole turn is on either side.
#[test]
fn a_plane_through_the_axis_halves_a_thread() {
    for turns in [1.0, 2.0, 4.0, 3.5] {
        let mut m = BRepModel::new();
        let ridge = helical_sweep(&mut m, &vee_ridge(0.0, 0.0, turns)).expect("ridge");
        let all = volume(&mut m, ridge);
        let side = solid(
            TopologyBuilder::new(&mut m)
                .create_box_3d(20.0, 20.0, 40.0)
                .expect("box"),
        );
        transform_solid(
            &mut m,
            side,
            Matrix4::from_translation(&Vector3::new(0.0, 10.0, 0.0)),
            TransformOptions::default(),
        )
        .expect("moved");
        let what = format!("{turns} turns");
        let half = op(&mut m, ridge, side, BooleanOp::Intersection)
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        // The ridge sets out where the plane is, and goes over first.
        close(
            volume(&mut m, half),
            all * f64::ceil(turns) * 0.5 / turns,
            &what,
        );
        sound(&mut m, half, &what);
    }
}

/// Half a rod standing on a rod, on the rod's own cylinder and over a part of
/// its seam: the joined wall is one face, its seam whole.
#[test]
fn a_seam_covered_part_of_the_way_stays_whole() {
    let mut m = BRepModel::new();
    let lower = rod(&mut m, 4.0, 0.0, 10.0);
    let upper = rod(&mut m, 4.0, 6.0, 8.0);
    for (what, by) in [("over the seam", 0.0), ("away from it", 4.0)] {
        let half = solid(
            TopologyBuilder::new(&mut m)
                .create_box_3d(8.0, 20.0, 40.0)
                .expect("box"),
        );
        // The box's near side a quarter of the way in from the rod's side.
        let place = Matrix4::from_axis_angle(&Vector3::Z, by).expect("turn")
            * Matrix4::from_translation(&Vector3::new(6.0, 0.0, 10.0));
        transform_solid(&mut m, half, place, TransformOptions::default()).expect("placed");
        let part = op(&mut m, upper, half, BooleanOp::Intersection).expect("part of a rod");
        let joined =
            op(&mut m, lower, part, BooleanOp::Union).unwrap_or_else(|e| panic!("{what}: {e}"));
        sound(&mut m, joined, what);
        // A circle's segment past `x = 2`, 4 more tall.
        let segment = 16.0 * (0.5f64).acos() - 2.0 * 12f64.sqrt();
        close(volume(&mut m, joined), PI * 160.0 + segment * 4.0, what);
    }
}

#[test]
fn a_bore_along_a_thread_and_a_plate_across_it_balance() {
    let b = m8();
    let mut m = BRepModel::new();
    let ridge = helical_sweep(&mut m, &b.ridge()).expect("ridge");
    let whole = b.ridge().volume();
    let bore = rod(&mut m, 3.6, 0.0, 30.0);
    let slab = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(20.0, 20.0, 3.1)
            .expect("box"),
    );
    let up = Matrix4::from_translation(&Vector3::new(0.0, 0.0, 10.0));
    transform_solid(&mut m, slab, up, TransformOptions::default()).expect("placed");
    let cone = turned(&mut m, &[[0.0, 6.0], [5.0, 6.0], [3.0, 18.0], [0.0, 18.0]]);
    for (what, tool) in [("bore", bore), ("plate", slab), ("cone", cone)] {
        let of = volume(&mut m, tool);
        let left = op(&mut m, ridge, tool, BooleanOp::Difference)
            .unwrap_or_else(|e| panic!("{what} cut: {e}"));
        let shared = op(&mut m, ridge, tool, BooleanOp::Intersection)
            .unwrap_or_else(|e| panic!("{what} shared: {e}"));
        let all = op(&mut m, ridge, tool, BooleanOp::Union)
            .unwrap_or_else(|e| panic!("{what} joined: {e}"));
        for s in [left, shared, all] {
            sound(&mut m, s, what);
        }
        let (l, s, a) = (
            volume(&mut m, left),
            volume(&mut m, shared),
            volume(&mut m, all),
        );
        close(l + s, whole, &format!("{what}: cut and shared"));
        close(a, whole + of - s, &format!("{what}: joined"));
        assert!(s > 0.0 && l > 0.0, "{what}");
    }
}

#[test]
fn a_hand_and_a_pose_change_nothing() {
    let turn = Matrix4::from_axis_angle(
        &Vector3::new(0.3, -0.7, 0.5).normalize().expect("unit"),
        1.1,
    )
    .expect("turn");
    let away = Matrix4::from_translation(&Vector3::new(31.0, -17.5, 8.25)) * turn;
    let mirror = Matrix4::from_scale(&Vector3::new(-1.0, 1.0, 1.0));
    let b = m8();
    for (what, by) in [("moved", away), ("left-handed", mirror)] {
        let mut m = BRepModel::new();
        let ridge = b.cut_ridge(&mut m);
        let shank = b.shank(&mut m);
        for s in [ridge, shank] {
            transform_solid(&mut m, s, by, TransformOptions::default()).expect("placed");
        }
        let bolt =
            op(&mut m, shank, ridge, BooleanOp::Union).unwrap_or_else(|e| panic!("{what}: {e}"));
        sound(&mut m, bolt, what);
        close(
            volume(&mut m, bolt),
            b.shank_volume() + b.ridge_volume(b.minor, true),
            what,
        );
    }
}

/// The boolean every caller reaches takes a threaded part too, and is exact on
/// it: whichever operand carries the thread.
#[test]
fn the_boolean_callers_reach_takes_a_thread() {
    use geometry_engine::operations::boolean::boolean_operation;
    let b = m8();
    let mut m = BRepModel::new();
    let ridge = helical_sweep(&mut m, &b.ridge()).expect("ridge");
    let clip = rod(&mut m, b.major + 1.0, b.lo, b.hi - b.lo);
    let options = BooleanOptions::default;
    let cut = boolean_operation(&mut m, clip, ridge, BooleanOp::Intersection, options())
        .expect("cut to length");
    let shank = b.shank(&mut m);
    let bolt = boolean_operation(&mut m, shank, cut, BooleanOp::Union, options()).expect("bolt");
    sound(&mut m, bolt, "bolt");
    let should = b.shank_volume() + b.ridge_volume(b.minor, true);
    close(volume(&mut m, bolt), should, "bolt");
    // A cut it has no answer for is refused, and the part is left as it was.
    let tilted = rod(&mut m, 1.0, -30.0, 60.0);
    let by = Matrix4::from_translation(&Vector3::new(0.0, 0.0, 12.0))
        * Matrix4::from_axis_angle(&Vector3::X, 1.3).expect("turn");
    transform_solid(&mut m, tilted, by, TransformOptions::default()).expect("placed");
    let e = boolean_operation(&mut m, bolt, tilted, BooleanOp::Difference, options())
        .expect_err("no closed form");
    assert!(e.to_string().contains("helicoid"), "{e}");
    close(volume(&mut m, bolt), should, "bolt after a refusal");
}

#[test]
fn a_cut_with_no_closed_form_is_refused_by_name() {
    let mut m = BRepModel::new();
    let ridge = helical_sweep(&mut m, &m8().ridge()).expect("ridge");
    let tilted = rod(&mut m, 1.0, -30.0, 60.0);
    let by = Matrix4::from_translation(&Vector3::new(0.0, 0.0, 10.0))
        * Matrix4::from_axis_angle(&Vector3::X, 1.3).expect("turn");
    transform_solid(&mut m, tilted, by, TransformOptions::default()).expect("placed");
    let e = op(&mut m, ridge, tilted, BooleanOp::Difference).expect_err("no closed form");
    let says = e.to_string();
    assert!(
        says.contains("helicoid") && says.contains("cylinder"),
        "{says}"
    );
    // One that passes clear of it is no matter.
    let clear = rod(&mut m, 2.0, -5.0, 60.0);
    let whole = volume(&mut m, ridge) + volume(&mut m, clear);
    let both = op(&mut m, ridge, clear, BooleanOp::Union).expect("clear");
    close(volume(&mut m, both), whole, "clear of each other");
}
