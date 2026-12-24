//! Surfaces that lie flat without stretch: planes, cylinders, cones and
//! extruded curves. They are recognised by shape, not by their STEP entity, so
//! a cylinder written as a B-spline unrolls like any other.

use super::nurbs::{Surface, V3, add, cross, dist, dot, frame, len, mul, scatter, smallest_axis, sub, unit};
use crate::geom::Pt;
use std::f64::consts::{PI, TAU};

/// Largest distance between a surface and the shape it is unrolled as, mm.
pub const FIT_TOL: f64 = 0.005;

/// The section of an extruded curve, by arc length.
#[derive(Clone, Debug)]
pub struct Section {
    surf: Surface,
    along_u: bool,
    fixed: f64,
    x: V3,
    y: V3,
    t: Vec<f64>,
    s: Vec<f64>,
    q: Vec<Pt>,
    closed: bool,
}

const GAUSS: [(f64, f64); 5] = [
    (0.046_910_077_030_668, 0.118_463_442_528_094_5),
    (0.230_765_344_947_158_5, 0.239_314_335_249_683_2),
    (0.5, 0.284_444_444_444_444_4),
    (0.769_234_655_052_841_5, 0.239_314_335_249_683_2),
    (0.953_089_922_969_332, 0.118_463_442_528_094_5),
];

impl Section {
    fn new(surf: &Surface, a: V3) -> Option<Section> {
        let (x, y) = frame(a);
        let (u0, u1, v0, v1) = surf.domain();
        let make = |along_u: bool| {
            let mut s = Section { surf: surf.clone(), along_u, fixed: if along_u { (v0 + v1) / 2.0 } else { (u0 + u1) / 2.0 }, x, y, t: vec![], s: vec![], q: vec![], closed: false };
            let spans = if along_u { surf.spans_u() } else { surf.spans_v() };
            let mut len = 0.0;
            for (i, &(a, b)) in spans.iter().enumerate() {
                let n = 48;
                for k in 0..=n {
                    if k == 0 && i > 0 {
                        continue;
                    }
                    let t = a + (b - a) * k as f64 / n as f64;
                    if let Some(&p) = s.t.last() {
                        len += s.length(p, t);
                    }
                    s.t.push(t);
                    s.s.push(len);
                    s.q.push(s.eval(t).0);
                }
            }
            s.closed = s.q.len() > 2 && s.q[0].dist(s.q[s.q.len() - 1]) < 1e-6;
            s
        };
        let (a, b) = (make(true), make(false));
        let s = if a.s.last()? >= b.s.last()? { a } else { b };
        (*s.s.last()? > 1e-6).then_some(s)
    }
    fn eval(&self, t: f64) -> (Pt, Pt) {
        let (p, d) = if self.along_u {
            let e = self.surf.eval(t, self.fixed);
            (e.0, e.1)
        } else {
            let e = self.surf.eval(self.fixed, t);
            (e.0, e.2)
        };
        (Pt::new(dot(p, self.x), dot(p, self.y)), Pt::new(dot(d, self.x), dot(d, self.y)))
    }
    fn length(&self, a: f64, b: f64) -> f64 {
        GAUSS.iter().map(|&(x, w)| self.eval(a + (b - a) * x).1.len() * w).sum::<f64>() * (b - a)
    }
    fn total(&self) -> f64 {
        self.s[self.s.len() - 1]
    }
    /// Arc length at the point of the section closest to `q`.
    fn param(&self, q: Pt) -> f64 {
        let k = (0..self.q.len()).min_by(|&i, &j| self.q[i].dist(q).total_cmp(&self.q[j].dist(q))).unwrap_or(0);
        let (lo, hi) = (self.t[k.saturating_sub(1)], self.t[(k + 1).min(self.t.len() - 1)]);
        let mut t = self.t[k];
        for _ in 0..30 {
            let (p, d) = self.eval(t);
            let r = q.sub(p);
            let dd = d.x * d.x + d.y * d.y;
            if dd <= 0.0 {
                break;
            }
            let n = (t + (r.x * d.x + r.y * d.y) / dd).clamp(lo, hi);
            if (n - t).abs() <= 1e-14 * (1.0 + t.abs()) {
                break;
            }
            t = n;
        }
        self.s[k] + if t >= self.t[k] { self.length(self.t[k], t) } else { -self.length(t, self.t[k]) }
    }
    fn at(&self, s: f64) -> (Pt, Pt) {
        let s = if self.closed { s.rem_euclid(self.total()) } else { s.clamp(0.0, self.total()) };
        let k = self.s.partition_point(|&x| x <= s).clamp(1, self.s.len() - 1) - 1;
        let w = self.s[k + 1] - self.s[k];
        let mut t = self.t[k] + if w > 0.0 { (s - self.s[k]) / w * (self.t[k + 1] - self.t[k]) } else { 0.0 };
        for _ in 0..8 {
            let v = self.eval(t).1.len();
            if v <= 0.0 {
                break;
            }
            t = (t - (self.s[k] + self.length(self.t[k], t) - s) / v).clamp(self.t[k], self.t[k + 1]);
        }
        self.eval(t)
    }
}

/// A surface with a length-true flat map. `param` gives surface coordinates
/// (which may repeat after a full turn), `flat` turns them into the pattern.
#[derive(Clone, Debug)]
pub enum Dev {
    Plane { o: V3, x: V3, y: V3 },
    /// (arc length round, height); axis `a` through `o`.
    Cylinder { o: V3, a: V3, x: V3, y: V3, r: f64 },
    /// (arc length of the section, height).
    Extruded { a: V3, sec: Box<Section> },
    /// (turn angle, distance from the apex).
    Cone { apex: V3, a: V3, x: V3, y: V3, half: f64 },
}

fn solve3(m: [[f64; 3]; 3], r: V3) -> Option<V3> {
    let c = |i: usize| [m[0][i], m[1][i], m[2][i]];
    let det = dot(c(0), cross(c(1), c(2)));
    let scale = len(c(0)) * len(c(1)) * len(c(2));
    (det.abs() > 1e-13 * scale).then(|| [dot(r, cross(c(1), c(2))) / det, dot(c(0), cross(r, c(2))) / det, dot(c(0), cross(c(1), r)) / det])
}

fn fit_circle(q: &[Pt]) -> Option<(Pt, f64)> {
    let n = q.len() as f64;
    let c = q.iter().fold(Pt::new(0.0, 0.0), |s, p| s.add(*p)).scale(1.0 / n);
    let (mut m, mut r) = ([[0.0; 3]; 3], [0.0; 3]);
    for p in q {
        let d = p.sub(c);
        let row = [d.x, d.y, 1.0];
        let z = d.x * d.x + d.y * d.y;
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += row[i] * row[j];
            }
            r[i] += row[i] * z;
        }
    }
    let s = solve3(m, r)?;
    let o = Pt::new(s[0] / 2.0, s[1] / 2.0);
    let rr = s[2] + o.x * o.x + o.y * o.y;
    (rr > 0.0).then(|| (o.add(c), rr.sqrt()))
}

impl Dev {
    /// Recognises a surface from samples (point, normal) and the face's boundary.
    pub fn detect(surf: &Surface, samples: &[(V3, V3)], boundary: &[V3]) -> Option<Dev> {
        if samples.len() < 4 {
            return None;
        }
        let n = samples.len() as f64;
        let c = mul(samples.iter().fold([0.0; 3], |s, p| add(s, p.0)), 1.0 / n);
        let all = || samples.iter().map(|s| s.0).chain(boundary.iter().copied());
        let holds = |d: &Dev| all().all(|p| dist(d.point(d.param(p, None)), p) <= FIT_TOL);

        // Plane
        let mut a = smallest_axis(scatter(samples.iter().map(|s| s.0), c));
        if samples.iter().map(|s| dot(s.1, a)).sum::<f64>() < 0.0 {
            a = mul(a, -1.0);
        }
        let (x, y) = frame(a);
        let plane = Dev::Plane { o: c, x, y };
        if holds(&plane) {
            return Some(plane);
        }

        // Cylinder or extruded curve: every normal is square to one direction.
        let a = smallest_axis(scatter(samples.iter().map(|s| s.1), [0.0; 3]));
        if samples.iter().all(|s| dot(s.1, a).abs() < 1e-3) {
            let (x, y) = frame(a);
            let q: Vec<Pt> = samples.iter().map(|s| Pt::new(dot(s.0, x), dot(s.0, y))).collect();
            if let Some((o, r)) = fit_circle(&q)
                && q.iter().all(|p| (p.dist(o) - r).abs() < 1e-4)
            {
                let cyl = Dev::Cylinder { o: add(mul(x, o.x), mul(y, o.y)), a, x, y, r };
                if holds(&cyl) {
                    return Some(cyl);
                }
            }
            if let Some(sec) = Section::new(surf, a) {
                let ext = Dev::Extruded { a, sec: Box::new(sec) };
                if holds(&ext) {
                    return Some(ext);
                }
            }
        }

        // Cone: every tangent plane goes through the apex.
        let (mut m, mut r) = ([[0.0; 3]; 3], [0.0; 3]);
        for (p, nn) in samples {
            for i in 0..3 {
                for j in 0..3 {
                    m[i][j] += nn[i] * nn[j];
                }
                r[i] += nn[i] * dot(*nn, sub(*p, c));
            }
        }
        let apex = add(solve3(m, r)?, c);
        let dirs: Vec<V3> = samples.iter().filter_map(|s| unit(sub(s.0, apex))).collect();
        let mean = mul(dirs.iter().fold([0.0; 3], |s, d| add(s, *d)), 1.0 / dirs.len() as f64);
        let mut a = smallest_axis(scatter(dirs.iter().copied(), mean));
        if dot(mean, a) < 0.0 {
            a = mul(a, -1.0);
        }
        let half = dot(mean, a).clamp(-1.0, 1.0).acos();
        let (x, y) = frame(a);
        let cone = Dev::Cone { apex, a, x, y, half };
        (half > 1e-4 && half < PI / 2.0 - 1e-4 && holds(&cone)).then_some(cone)
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Dev::Plane { .. } => "flat",
            Dev::Cylinder { .. } => "cylinder",
            Dev::Extruded { .. } => "curved one way",
            Dev::Cone { .. } => "cone",
        }
    }

    /// After how much of the first coordinate the surface meets itself.
    pub fn period(&self) -> Option<f64> {
        match self {
            Dev::Plane { .. } => None,
            Dev::Cylinder { r, .. } => Some(TAU * r),
            Dev::Extruded { sec, .. } => sec.closed.then(|| sec.total()),
            Dev::Cone { .. } => Some(TAU),
        }
    }

    pub fn apex(&self) -> Option<V3> {
        if let Dev::Cone { apex, .. } = self { Some(*apex) } else { None }
    }

    /// Surface coordinates of a point; the turn closest to `prev` when given.
    pub fn param(&self, p: V3, prev: Option<Pt>) -> Pt {
        let q = match self {
            Dev::Plane { o, x, y } => Pt::new(dot(sub(p, *o), *x), dot(sub(p, *o), *y)),
            Dev::Cylinder { o, a, x, y, r } => {
                let d = sub(p, *o);
                Pt::new(r * dot(d, *y).atan2(dot(d, *x)), dot(p, *a))
            }
            Dev::Extruded { a, sec } => Pt::new(sec.param(Pt::new(dot(p, sec.x), dot(p, sec.y))), dot(p, *a)),
            Dev::Cone { apex, x, y, .. } => {
                let d = sub(p, *apex);
                let s = len(d);
                if s < 1e-6 {
                    return Pt::new(prev.map_or(0.0, |q| q.x), 0.0);
                }
                Pt::new(dot(d, *y).atan2(dot(d, *x)), s)
            }
        };
        match (self.period(), prev) {
            (Some(l), Some(o)) => Pt::new(q.x + ((o.x - q.x) / l).round() * l, q.y),
            _ => q,
        }
    }

    pub fn point(&self, q: Pt) -> V3 {
        match self {
            Dev::Plane { o, x, y } => add(*o, add(mul(*x, q.x), mul(*y, q.y))),
            Dev::Cylinder { o, a, x, y, r } => {
                let (s, c) = (q.x / r).sin_cos();
                add(add(*o, mul(*a, q.y)), add(mul(*x, r * c), mul(*y, r * s)))
            }
            Dev::Extruded { a, sec } => {
                let c = sec.at(q.x).0;
                add(mul(*a, q.y), add(mul(sec.x, c.x), mul(sec.y, c.y)))
            }
            Dev::Cone { apex, .. } => add(*apex, mul(self.cone_dirs(q).0, q.y)),
        }
    }

    /// Unit directions of a cone at a turn angle: away from the apex, and round it.
    fn cone_dirs(&self, q: Pt) -> (V3, V3) {
        let Dev::Cone { a, x, y, half, .. } = self else { return ([0.0; 3], [0.0; 3]) };
        let (s, c) = q.x.sin_cos();
        let (sh, ch) = half.sin_cos();
        (add(mul(*a, ch), add(mul(*x, sh * c), mul(*y, sh * s))), add(mul(*x, -s), mul(*y, c)))
    }

    /// Position in the flat pattern.
    pub fn flat(&self, q: Pt) -> Pt {
        match self {
            Dev::Cone { half, .. } => {
                let (s, c) = (q.x * half.sin()).sin_cos();
                Pt::new(q.y * c, q.y * s)
            }
            _ => q,
        }
    }

    /// Inverse of `flat`, on the turn closest to the angle `near`.
    pub fn unflat(&self, f: Pt, near: f64) -> Pt {
        match self {
            Dev::Cone { half, .. } => {
                let k = half.sin();
                let phi = f.y.atan2(f.x);
                Pt::new((phi + ((near * k - phi) / TAU).round() * TAU) / k, f.len())
            }
            _ => f,
        }
    }

    /// The directions on the surface that lie along x and y of the pattern.
    pub fn axes(&self, q: Pt) -> (V3, V3) {
        match self {
            Dev::Plane { x, y, .. } => (*x, *y),
            Dev::Cylinder { a, x, y, r, .. } => {
                let (s, c) = (q.x / r).sin_cos();
                (add(mul(*x, -s), mul(*y, c)), *a)
            }
            Dev::Extruded { a, sec } => {
                let d = sec.at(q.x).1;
                (unit(add(mul(sec.x, d.x), mul(sec.y, d.y))).unwrap_or(sec.x), *a)
            }
            Dev::Cone { half, .. } => {
                let (d, t) = self.cone_dirs(q);
                let (s, c) = (q.x * half.sin()).sin_cos();
                (sub(mul(d, c), mul(t, s)), add(mul(d, s), mul(t, c)))
            }
        }
    }

    /// The side from which the pattern is seen as drawn (x to the right, y up).
    pub fn normal(&self, q: Pt) -> V3 {
        let (x, y) = self.axes(q);
        cross(x, y)
    }

    /// Radius of curvature, for how finely to draw it. None for a plane.
    pub fn turn_length(&self, q: Pt) -> Option<f64> {
        match self {
            Dev::Plane { .. } => None,
            Dev::Cylinder { r, .. } => Some(*r),
            Dev::Extruded { sec, .. } => Some(sec.total() / 4.0),
            Dev::Cone { half, .. } => Some(q.y * half.tan()),
        }
    }
}
