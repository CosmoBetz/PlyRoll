//! Evaluation of rational B-spline curves and surfaces, and small 3D vector maths.

pub type V3 = [f64; 3];

pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn mul(a: V3, k: f64) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}
pub fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub fn len(a: V3) -> f64 {
    dot(a, a).sqrt()
}
pub fn dist(a: V3, b: V3) -> f64 {
    len(sub(a, b))
}
/// Unit vector; None when `a` has no usable direction.
pub fn unit(a: V3) -> Option<V3> {
    let l = len(a);
    (l > 1e-12 && l.is_finite()).then(|| mul(a, 1.0 / l))
}
/// Two unit vectors that complete `n` to a right-handed frame (x, y, n).
pub fn frame(n: V3) -> (V3, V3) {
    let k = (0..3).min_by(|&i, &j| n[i].abs().total_cmp(&n[j].abs())).unwrap_or(0);
    let mut e = [0.0; 3];
    e[k] = 1.0;
    let x = unit(cross(e, n)).unwrap_or([1.0, 0.0, 0.0]);
    (x, cross(n, x))
}

/// Eigenvector of the smallest eigenvalue of a symmetric 3×3 matrix (Jacobi).
pub fn smallest_axis(mut m: [[f64; 3]; 3]) -> V3 {
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..60 {
        let (p, q) = [(0, 1), (0, 2), (1, 2)].into_iter().max_by(|a, b| m[a.0][a.1].abs().total_cmp(&m[b.0][b.1].abs())).unwrap_or((0, 1));
        if m[p][q].abs() < 1e-300 {
            break;
        }
        let th = (m[q][q] - m[p][p]) / (2.0 * m[p][q]);
        let t = if th >= 0.0 { 1.0 / (th + (1.0 + th * th).sqrt()) } else { 1.0 / (th - (1.0 + th * th).sqrt()) };
        let c = 1.0 / (1.0 + t * t).sqrt();
        let s = t * c;
        for r in &mut m {
            (r[p], r[q]) = (c * r[p] - s * r[q], s * r[p] + c * r[q]);
        }
        let (rp, rq) = (m[p], m[q]);
        for k in 0..3 {
            m[p][k] = c * rp[k] - s * rq[k];
            m[q][k] = s * rp[k] + c * rq[k];
        }
        for r in &mut v {
            (r[p], r[q]) = (c * r[p] - s * r[q], s * r[p] + c * r[q]);
        }
    }
    let k = (0..3).min_by(|&i, &j| m[i][i].total_cmp(&m[j][j])).unwrap_or(0);
    unit([v[0][k], v[1][k], v[2][k]]).unwrap_or([0.0, 0.0, 1.0])
}

/// Σ (p−c)(p−c)ᵀ of points, about `c`.
pub fn scatter(pts: impl Iterator<Item = V3>, c: V3) -> [[f64; 3]; 3] {
    let mut m = [[0.0; 3]; 3];
    for p in pts {
        let d = sub(p, c);
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += d[i] * d[j];
            }
        }
    }
    m
}

/// A placement: `p' = r·p + t`, after scaling to mm.
#[derive(Clone, Copy, Debug)]
pub struct Place(pub [[f64; 4]; 3]);

impl Place {
    pub fn scale(k: f64) -> Self {
        Place([[k, 0.0, 0.0, 0.0], [0.0, k, 0.0, 0.0], [0.0, 0.0, k, 0.0]])
    }
    pub fn apply(&self, p: V3) -> V3 {
        std::array::from_fn(|i| dot([self.0[i][0], self.0[i][1], self.0[i][2]], p) + self.0[i][3])
    }
    /// `self` after `inner`.
    pub fn after(&self, inner: &[[f64; 4]; 4]) -> Place {
        let mut o = [[0.0; 4]; 3];
        for (i, row) in o.iter_mut().enumerate() {
            for (j, x) in row.iter_mut().enumerate() {
                *x = (0..3).map(|k| self.0[i][k] * inner[k][j]).sum::<f64>() + if j == 3 { self.0[i][3] } else { 0.0 };
            }
        }
        Place(o)
    }
}

/// Non-zero basis functions of degree `p` at `t` and their derivatives, with the first index.
fn basis(knots: &[f64], n: usize, p: usize, t: f64) -> (usize, Vec<f64>, Vec<f64>) {
    let t = t.clamp(knots[p], knots[n]);
    // The knot span [k_i, k_{i+1}) with t inside; the last non-empty one at the end.
    let mut i = knots[p..=n].partition_point(|&k| k <= t) + p - 1;
    i = i.min(n - 1);
    while i > p && knots[i] >= knots[i + 1] {
        i -= 1;
    }
    let mut b = vec![1.0];
    let mut lower = vec![1.0];
    for d in 1..=p {
        if d == p {
            lower = b.clone();
        }
        let mut next = vec![0.0; d + 1];
        for (j, &x) in b.iter().enumerate() {
            // b[j] is N_{i-d+1+j, d-1}, with support k[a]..k[a+d].
            let a = i + 1 + j - d;
            let w = knots[a + d] - knots[a];
            let r = if w > 0.0 { x / w } else { 0.0 };
            next[j] += (knots[a + d] - t) * r;
            next[j + 1] += (t - knots[a]) * r;
        }
        b = next;
    }
    let mut der = vec![0.0; p + 1];
    if p > 0 {
        for (j, &x) in lower.iter().enumerate() {
            let a = i + 1 + j - p;
            let w = knots[a + p] - knots[a];
            let r = if w > 0.0 { p as f64 * x / w } else { 0.0 };
            der[j] -= r;
            der[j + 1] += r;
        }
    }
    (i - p, b, der)
}

fn spans(knots: &[f64], n: usize, p: usize) -> Vec<(f64, f64)> {
    knots[p..=n].windows(2).filter(|w| w[1] - w[0] > 1e-14 * (knots[n] - knots[p]).abs().max(1e-300)).map(|w| (w[0], w[1])).collect()
}

/// Splits a homogeneous point and derivatives into 3D.
fn project(h: [f64; 4], d: [f64; 4]) -> (V3, V3) {
    let p = [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
    (p, [(d[0] - d[3] * p[0]) / h[3], (d[1] - d[3] * p[1]) / h[3], (d[2] - d[3] * p[2]) / h[3]])
}

fn homogeneous(p: V3, w: f64) -> [f64; 4] {
    [p[0] * w, p[1] * w, p[2] * w, w]
}

#[derive(Clone, Debug)]
pub struct Curve {
    p: usize,
    cps: Vec<[f64; 4]>,
    knots: Vec<f64>,
}

impl Curve {
    pub fn new(degree: usize, points: &[V3], weights: &[f64], knots: &[f64], at: &Place) -> Option<Curve> {
        let ok = degree >= 1 && points.len() > degree && weights.len() == points.len() && knots.len() == points.len() + degree + 1;
        let cps = points.iter().zip(weights).map(|(&p, &w)| homogeneous(at.apply(p), w)).collect();
        ok.then(|| Curve { p: degree, cps, knots: knots.to_vec() })
    }
    pub fn degree(&self) -> usize {
        self.p
    }
    pub fn domain(&self) -> (f64, f64) {
        (self.knots[self.p], self.knots[self.cps.len()])
    }
    pub fn spans(&self) -> Vec<(f64, f64)> {
        spans(&self.knots, self.cps.len(), self.p)
    }
    pub fn eval(&self, t: f64) -> (V3, V3) {
        let (i, b, d) = basis(&self.knots, self.cps.len(), self.p, t);
        let (mut h, mut dh) = ([0.0; 4], [0.0; 4]);
        for (j, (b, d)) in b.iter().zip(&d).enumerate() {
            for k in 0..4 {
                h[k] += b * self.cps[i + j][k];
                dh[k] += d * self.cps[i + j][k];
            }
        }
        project(h, dh)
    }
    pub fn at(&self, t: f64) -> V3 {
        self.eval(t).0
    }
}

#[derive(Clone, Debug)]
pub struct Surface {
    pu: usize,
    pv: usize,
    nu: usize,
    nv: usize,
    cps: Vec<[f64; 4]>,
    ku: Vec<f64>,
    kv: Vec<f64>,
    /// Meets itself after the full u or v range.
    closed: (bool, bool),
}

impl Surface {
    pub fn new(s: &step_io::scene::NurbsSurface, at: &Place) -> Option<Surface> {
        let (nu, nv) = (s.control_points.len(), s.control_points.first()?.len());
        let ok = s.degree_u >= 1
            && s.degree_v >= 1
            && nu > s.degree_u
            && nv > s.degree_v
            && s.knots_u.len() == nu + s.degree_u + 1
            && s.knots_v.len() == nv + s.degree_v + 1
            && s.control_points.iter().all(|r| r.len() == nv);
        if !ok {
            return None;
        }
        let cps = s.control_points.iter().flatten().zip(s.weights.iter().flatten()).map(|(&p, &w)| homogeneous(at.apply(p), w)).collect::<Vec<_>>();
        if cps.len() != nu * nv {
            return None;
        }
        let mut o = Surface { pu: s.degree_u, pv: s.degree_v, nu, nv, cps, ku: s.knots_u.clone(), kv: s.knots_v.clone(), closed: (false, false) };
        let (u0, u1, v0, v1) = o.domain();
        let same = |a: V3, b: V3| dist(a, b) < 1e-6;
        let mid = |a: f64, b: f64, k: usize| a + (b - a) * k as f64 / 4.0;
        o.closed = ((0..5).all(|k| same(o.at(u0, mid(v0, v1, k)), o.at(u1, mid(v0, v1, k)))), (0..5).all(|k| same(o.at(mid(u0, u1, k), v0), o.at(mid(u0, u1, k), v1))));
        Some(o)
    }
    /// The range after which u and v repeat, where they do.
    pub fn periods(&self) -> [Option<f64>; 2] {
        let (u0, u1, v0, v1) = self.domain();
        [self.closed.0.then_some(u1 - u0), self.closed.1.then_some(v1 - v0)]
    }
    /// Brings parameters back into range: round a closed surface, to the border of others.
    pub fn bring_in(&self, u: f64, v: f64) -> (f64, f64) {
        let (u0, u1, v0, v1) = self.domain();
        let f = |x: f64, a: f64, b: f64, closed: bool| if x >= a && x <= b { x } else if closed { a + (x - a).rem_euclid(b - a) } else { x.clamp(a, b) };
        (f(u, u0, u1, self.closed.0), f(v, v0, v1, self.closed.1))
    }
    /// (u0, u1, v0, v1)
    pub fn domain(&self) -> (f64, f64, f64, f64) {
        (self.ku[self.pu], self.ku[self.nu], self.kv[self.pv], self.kv[self.nv])
    }
    pub fn spans_u(&self) -> Vec<(f64, f64)> {
        spans(&self.ku, self.nu, self.pu)
    }
    pub fn spans_v(&self) -> Vec<(f64, f64)> {
        spans(&self.kv, self.nv, self.pv)
    }
    /// Point and the derivatives along u and v.
    pub fn eval(&self, u: f64, v: f64) -> (V3, V3, V3) {
        let (i, bu, du) = basis(&self.ku, self.nu, self.pu, u);
        let (j, bv, dv) = basis(&self.kv, self.nv, self.pv, v);
        let (mut h, mut hu, mut hv) = ([0.0; 4], [0.0; 4], [0.0; 4]);
        for a in 0..=self.pu {
            for b in 0..=self.pv {
                let c = &self.cps[(i + a) * self.nv + j + b];
                for k in 0..4 {
                    h[k] += bu[a] * bv[b] * c[k];
                    hu[k] += du[a] * bv[b] * c[k];
                    hv[k] += bu[a] * dv[b] * c[k];
                }
            }
        }
        let (p, pu) = project(h, hu);
        (p, pu, project(h, hv).1)
    }
    pub fn at(&self, u: f64, v: f64) -> V3 {
        self.eval(u, v).0
    }
    pub fn normal(&self, u: f64, v: f64) -> Option<V3> {
        let (_, su, sv) = self.eval(u, v);
        let (a, b) = (unit(su)?, unit(sv)?);
        let n = cross(a, b);
        (len(n) > 1e-6).then(|| unit(n)).flatten()
    }
    /// Closest parameters to `p` from a seed (Gauss–Newton), and the distance left.
    pub fn refine(&self, p: V3, seed: (f64, f64)) -> (f64, f64, f64) {
        let (u0, u1, v0, v1) = self.domain();
        let (mut u, mut v) = seed;
        let mut best = (u, v, f64::MAX);
        for _ in 0..25 {
            let (s, su, sv) = self.eval(u, v);
            let r = sub(p, s);
            let d = len(r);
            if d < best.2 {
                best = (u, v, d);
            }
            let (a, b, c) = (dot(su, su), dot(su, sv), dot(sv, sv));
            let (e, f) = (dot(r, su), dot(r, sv));
            let det = a * c - b * b;
            let (du, dv) = if det > 1e-14 * a * c && det > 0.0 {
                ((e * c - f * b) / det, (f * a - e * b) / det)
            } else if a > c {
                (e / a, 0.0)
            } else if c > 0.0 {
                (0.0, f / c)
            } else {
                break;
            };
            let (nu, nv) = self.bring_in(u + du, v + dv);
            if (nu - u).abs() <= 1e-13 * (u1 - u0) && (nv - v).abs() <= 1e-13 * (v1 - v0) {
                break;
            }
            (u, v) = (nu, nv);
        }
        best
    }
}
