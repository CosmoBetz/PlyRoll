//! Triangles and lines to show a model, and fibre lines on its faces.

use super::loops::{self, points};
use super::nurbs::{Surface, V3, add, cross, dist, dot, frame, len, mul, sub, unit};
use super::{Face, Model, facing};
use crate::geom::{Affine, Pt, find_self_intersection, point_in_polygon};
use serde::Serialize;
use spade::{ConstrainedDelaunayTriangulation, Point2, Triangulation};

/// Everything the 3D view draws. Three numbers per vertex.
#[derive(Clone, Debug, Serialize)]
pub struct ModelView {
    pub file: std::path::PathBuf,
    pub unit: Option<String>,
    pub bodies: Vec<String>,
    pub positions: Vec<f32>,
    pub normals: Vec<f32>,
    /// Vertex indices, three per triangle, counter-clockwise from outside.
    pub index: Vec<u32>,
    pub faces: Vec<FaceView>,
    /// Edges as polylines, three numbers per point.
    pub edges: Vec<Vec<f32>>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FaceView {
    pub body: usize,
    /// Range in `index`.
    pub start: usize,
    pub count: usize,
    pub kind: &'static str,
    /// mm²; None when the face cannot be laid flat.
    pub area: Option<f64>,
    /// Why the face cannot be a ply.
    pub reason: Option<String>,
    pub color: Option<[f32; 3]>,
    /// Faces across an edge without a kink.
    pub smooth: Vec<usize>,
}

struct Mesh {
    pos: Vec<V3>,
    normal: Vec<V3>,
    tri: Vec<[usize; 3]>,
}

/// Points and unit normals over a surface, or with a boundary over the part
/// of it that the face covers.
pub fn samples(s: &Surface, boundary: Option<&[V3]>) -> Vec<(V3, V3)> {
    let (u0, u1, v0, v1) = boundary.map_or(s.domain(), |b| region(s, b));
    let mut out = Vec::new();
    let n = 10;
    for i in 0..=n {
        for j in 0..=n {
            // Off the very border, where a pole or tip has no normal.
            let f = |k: usize| 0.002 + 0.996 * k as f64 / n as f64;
            let (u, v) = (u0 + (u1 - u0) * f(i), v0 + (v1 - v0) * f(j));
            if let Some(nn) = s.normal(u, v) {
                out.push((s.at(u, v), nn));
            }
        }
    }
    out
}

struct Grid(Vec<(f64, f64, V3)>);

impl Grid {
    fn new(s: &Surface) -> Grid {
        let nodes = |sp: Vec<(f64, f64)>| -> Vec<f64> {
            let k = (24 / sp.len().max(1)).clamp(2, 12);
            let mut o: Vec<f64> = sp.iter().flat_map(|&(a, b)| (0..k).map(move |i| a + (b - a) * i as f64 / k as f64)).collect();
            o.extend(sp.last().map(|s| s.1));
            o
        };
        let (us, vs) = (nodes(s.spans_u()), nodes(s.spans_v()));
        Grid(us.iter().flat_map(|&u| vs.iter().map(move |&v| (u, v))).map(|(u, v)| (u, v, s.at(u, v))).collect())
    }
    fn seed(&self, p: V3) -> (f64, f64) {
        self.0.iter().min_by(|a, b| dist(a.2, p).total_cmp(&dist(b.2, p))).map_or((0.0, 0.0), |g| (g.0, g.1))
    }
}

/// Parameter range of the boundary: a free-form surface may go on far beyond
/// the face, and only the face matters.
fn region(s: &Surface, boundary: &[V3]) -> (f64, f64, f64, f64) {
    let full = s.domain();
    if boundary.is_empty() {
        return full;
    }
    let g = Grid::new(s);
    let (mut a, mut b, mut c, mut d) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for &p in boundary {
        let (u, v, off) = s.refine(p, g.seed(p));
        if off > 0.05 {
            return full;
        }
        (a, b, c, d) = (a.min(u), b.max(u), c.min(v), d.max(v));
    }
    if b - a < 1e-6 * (full.1 - full.0) || d - c < 1e-6 * (full.3 - full.2) { full } else { (a, b, c, d) }
}

/// Triangulates loops (outer first) with extra points inside.
fn fill(loops: &[Vec<Pt>], inner: &[Pt]) -> Option<(Vec<Pt>, Vec<[usize; 3]>)> {
    let mut cdt = ConstrainedDelaunayTriangulation::<Point2<f64>>::new();
    for l in loops {
        let mut h = Vec::new();
        for p in l {
            h.push(cdt.insert(Point2::new(p.x, p.y)).ok()?);
        }
        h.dedup();
        for i in 0..h.len() {
            let (a, b) = (h[i], h[(i + 1) % h.len()]);
            if a != b && cdt.can_add_constraint(a, b) {
                cdt.add_constraint(a, b);
            }
        }
    }
    for p in inner {
        cdt.insert(Point2::new(p.x, p.y)).ok()?;
    }
    let pts: Vec<Pt> = cdt.vertices().map(|v| Pt::new(v.position().x, v.position().y)).collect();
    let inside = within(loops);
    let tri = cdt
        .inner_faces()
        .map(|f| f.vertices().map(|v| v.index()))
        .filter(|t| inside(pts[t[0]].add(pts[t[1]]).add(pts[t[2]]).scale(1.0 / 3.0)))
        .collect::<Vec<_>>();
    (!tri.is_empty()).then_some((pts, tri))
}

/// Whether a point is inside the outline and outside the holes.
fn within(loops: &[Vec<Pt>]) -> impl Fn(Pt) -> bool {
    let boxes: Vec<_> = loops.iter().map(|l| crate::geom::BBox::of(l)).collect();
    move |p| loops.iter().zip(&boxes).filter(|(l, b)| p.x >= b.min.x && p.x <= b.max.x && p.y >= b.min.y && p.y <= b.max.y && point_in_polygon(p, l)).count() % 2 == 1
}

/// Grid points inside the loops, clear of the boundary.
fn grid(loops: &[Vec<Pt>], dx: f64, dy: f64) -> Vec<Pt> {
    let b = crate::geom::BBox::of(&loops[0]);
    let cap = |w: f64, d: f64| ((w / d).ceil() as usize).clamp(1, 60);
    let (nx, ny) = (cap(b.width(), dx), cap(b.height(), dy));
    let (dx, dy) = (b.width() / nx as f64, b.height() / ny as f64);
    let clear = |p: Pt| loops.iter().flatten().all(|q| ((q.x - p.x) / dx).hypot((q.y - p.y) / dy) > 0.4);
    let inside = within(loops);
    let mut out = Vec::new();
    for i in 1..nx {
        for j in 1..ny {
            let p = Pt::new(b.min.x + dx * i as f64, b.min.y + dy * j as f64);
            if inside(p) && clear(p) {
                out.push(p);
            }
        }
    }
    out
}

impl Model {
    fn coarse_run(&self, e: usize, fwd: bool) -> Vec<V3> {
        let mut p: Vec<V3> = self.edges[e].coarse.iter().map(|&i| self.edges[e].pts[i]).collect();
        if !fwd {
            p.reverse();
        }
        p
    }

    /// Mesh of a face that lies flat: triangles in its pattern, put back on the surface.
    fn mesh_unrolled(&self, f: &Face) -> Option<Mesh> {
        let u = f.unrolled.as_ref().ok()?;
        // Steps round a bend and along it: finer on a large radius, as for the edges.
        let step = u.dev.turn_length(u.mid).map(|r| {
            let gap = (self.size * 1e-4).clamp(0.005, 0.5);
            let a = 2.0 * (1.0 - (gap / r).min(0.5)).acos();
            (r * a.clamp(0.1, 0.35), (r * 0.8).max(self.size / 25.0))
        });
        // Keep the points the neighbours use too, so no gaps show.
        let mut flat: Vec<Vec<Pt>> = Vec::new();
        for l in &u.loops {
            let mut out = Vec::new();
            for i in l {
                let n = i.q.len();
                match i.edge {
                    Some(e) if self.edges[e].pts.len() == n => {
                        let mut k: Vec<usize> = self.edges[e].coarse.iter().map(|&k| if i.fwd { k } else { n - 1 - k }).collect();
                        k.sort_unstable();
                        // Long straight edges of a bend get points between their ends,
                        // on the line, so the triangles there are not needles.
                        if let (Some((_, along)), &[a, b]) = (step, &k[..]) {
                            let (a, b) = (i.q[a], i.q[b]);
                            let n = ((a.dist(b) / along).ceil() as usize).clamp(1, 60);
                            out.extend((0..n).map(|k| a.add(b.sub(a).scale(k as f64 / n as f64))));
                            continue;
                        }
                        out.extend(k[..k.len() - 1].iter().map(|&k| i.q[k]));
                    }
                    _ => out.extend(i.q[..n - 1].iter().step_by((n / 24).max(1))),
                }
            }
            flat.push(out);
        }
        let near = u.mid.x;
        let inner = step.map_or(vec![], |(round, along)| grid(&flat, round, along));
        let (pts, tri) = fill(&flat, &inner)?;
        let sign = if u.outward { 1.0 } else { -1.0 };
        let q: Vec<Pt> = pts.iter().map(|&p| u.dev.unflat(p, near)).collect();
        let pos = q.iter().map(|&q| u.dev.point(q)).collect();
        let normal = q.iter().map(|&q| mul(u.dev.normal(q), sign)).collect();
        Some(Mesh { pos, normal, tri })
    }

    /// Mesh of any other face, for display only.
    fn mesh_free(&self, f: &Face) -> Option<Mesh> {
        let s = f.surf.as_ref()?;
        let sign = if f.outward { 1.0 } else { -1.0 };
        let at = |u: f64, v: f64| (s.at(u, v), mul(s.normal(u, v).unwrap_or([0.0; 3]), sign));
        let raw: Vec<Vec<(usize, bool, Vec<V3>)>> = f.loops.iter().map(|l| l.iter().map(|&(e, fwd)| (e, fwd, self.coarse_run(e, fwd))).collect()).collect();
        let g = Grid::new(s);
        let (u0, u1, v0, v1) = s.domain();
        let whole = || {
            let n = 32;
            let mut m = Mesh { pos: vec![], normal: vec![], tri: vec![] };
            for i in 0..=n {
                for j in 0..=n {
                    let (p, nn) = at(u0 + (u1 - u0) * i as f64 / n as f64, v0 + (v1 - v0) * j as f64 / n as f64);
                    m.pos.push(p);
                    m.normal.push(nn);
                }
            }
            for i in 0..n {
                for j in 0..n {
                    let k = i * (n + 1) + j;
                    m.tri.extend([[k, k + n + 1, k + 1], [k + 1, k + n + 1, k + n + 2]]);
                }
            }
            m
        };
        if raw.iter().all(|l| l.is_empty()) {
            return Some(whole());
        }

        // Most patches can be drawn from one direction: triangulate what is seen from there.
        // A seam is run along twice and bounds nothing.
        let seam = |e: usize| raw.iter().flatten().filter(|x| x.0 == e).count() > 1;
        let lines: Vec<Vec<V3>> = raw.iter().map(|l| l.iter().filter(|e| !seam(e.0)).flat_map(|e| e.2[..e.2.len() - 1].iter().copied()).collect()).filter(|l: &Vec<V3>| !l.is_empty()).collect();
        let newell = |l: &Vec<V3>| (0..l.len()).fold([0.0; 3], |a, i| add(a, cross(sub(l[i], l[0]), sub(l[(i + 1) % l.len()], l[0]))));
        let big = lines.iter().map(newell).max_by(|a, b| len(*a).total_cmp(&len(*b))).unwrap_or([0.0; 3]);
        if let Some(n) = unit(big) {
            let (x, y) = frame(n);
            let to2 = |p: V3| Pt::new(dot(p, x), dot(p, y));
            let mut flat: Vec<Vec<Pt>> = lines.iter().map(|l| l.iter().map(|&p| to2(p)).collect()).collect();
            flat.sort_by(|a, b| crate::geom::signed_area(b).abs().total_cmp(&crate::geom::signed_area(a).abs()));
            let steep = |p: V3| {
                let (u, v, _) = s.refine(p, g.seed(p));
                s.normal(u, v).map(|m| dot(m, n))
            };
            let slopes: Vec<f64> = lines.iter().flatten().step_by(2).filter_map(|&p| steep(p)).collect();
            let one_way = slopes.iter().all(|d| *d > 0.05) || slopes.iter().all(|d| *d < -0.05);
            if one_way && flat.iter().all(|l| l.len() > 2 && find_self_intersection(l).is_none()) {
                let b = crate::geom::BBox::of(&flat[0]);
                let inner = grid(&flat, b.width() / 14.0, b.height() / 14.0);
                if let Some((pts, tri)) = fill(&flat, &inner) {
                    let sign = slopes.first().map_or(1.0, |d| d.signum());
                    let front: Vec<_> = g.0.iter().filter(|q| s.normal(q.0, q.1).is_some_and(|m| dot(m, n) * sign > 0.05)).collect();
                    let known: Vec<V3> = lines.iter().flatten().copied().collect();
                    let lift = |p: Pt| -> Option<(V3, V3)> {
                        if let Some(k) = known.iter().find(|k| to2(**k).dist(p) < 1e-7) {
                            let (u, v, _) = s.refine(*k, g.seed(*k));
                            return Some((*k, at(u, v).1));
                        }
                        // The point of the surface above p, on the side the boundary is on.
                        let seed = front.iter().min_by(|a, b| to2(a.2).dist(p).total_cmp(&to2(b.2).dist(p)))?;
                        let (mut u, mut v) = (seed.0, seed.1);
                        for _ in 0..20 {
                            let (q, su, sv) = s.eval(u, v);
                            let r = p.sub(to2(q));
                            let (a, b) = (to2(su), to2(sv));
                            let det = a.x * b.y - a.y * b.x;
                            if det.abs() < 1e-14 {
                                break;
                            }
                            (u, v) = s.bring_in(u + (r.x * b.y - r.y * b.x) / det, v + (a.x * r.y - a.y * r.x) / det);
                        }
                        if to2(s.at(u, v)).dist(p) >= 0.01 {
                            // Next to a pole: slide up the line of sight to the closest tangent plane instead.
                            let mut x = add(add(mul(x, p.x), mul(y, p.y)), mul(n, dot(seed.2, n)));
                            (u, v) = (seed.0, seed.1);
                            for _ in 0..40 {
                                (u, v, _) = s.refine(x, (u, v));
                                let Some(m) = s.normal(u, v) else { break };
                                x = add(x, mul(n, dot(sub(s.at(u, v), x), m) / dot(n, m)));
                            }
                        }
                        let (q, nn) = at(u, v);
                        (to2(q).dist(p) < 0.01).then_some((q, nn))
                    };
                    if let Some(v) = pts.iter().map(|&p| lift(p)).collect::<Option<Vec<_>>>() {
                        let (pos, normal) = v.into_iter().unzip();
                        return Some(Mesh { pos, normal, tri });
                    }
                }
            }
        }

        // Otherwise follow the boundary in the surface's own coordinates.
        let mid = |a: f64, b: f64| (a + b) / 2.0;
        let [pu, pv] = s.periods();
        let param = |p: V3, prev: Option<Pt>| {
            let wrap = |x: f64, a: f64, l: Option<f64>| l.map_or(x, |l| a + (x - a).rem_euclid(l));
            let mut best = s.refine(p, g.seed(p));
            if let Some(o) = prev {
                let near = s.refine(p, (wrap(o.x, u0, pu), wrap(o.y, v0, pv)));
                if near.2 < best.2 + 1e-4 {
                    best = near;
                }
            }
            let turn = |x: f64, o: f64, l: Option<f64>| l.map_or(x, |l| x + ((o - x) / l).round() * l);
            prev.map_or(Pt::new(best.0, best.1), |o| Pt::new(turn(best.0, o.x, pu), turn(best.1, o.y, pv)))
        };
        let l = loops::build(&raw, &param, [pu, pv], None).ok()?;
        // Even out both directions, so triangles are not needles.
        let (_, su, sv) = s.eval(mid(u0, u1), mid(v0, v1));
        let (ku, kv) = (len(su).max(1e-9), len(sv).max(1e-9));
        let flat: Vec<Vec<Pt>> = l.iter().map(|l| points(l).iter().map(|p| Pt::new(p.x * ku, p.y * kv)).collect()).collect();
        let b = crate::geom::BBox::of(&flat[0]);
        let (pts, tri) = fill(&flat, &grid(&flat, b.width() / 24.0, b.height() / 24.0))?;
        let wrap = |x: f64, a: f64, l: Option<f64>| l.map_or(x, |l| a + (x - a).rem_euclid(l));
        let (pos, normal) = pts.iter().map(|p| at(wrap(p.x / ku, u0, pu), wrap(p.y / kv, v0, pv))).unzip();
        Some(Mesh { pos, normal, tri })
    }

    pub fn view(&self) -> ModelView {
        let mut o = ModelView { file: self.file.clone(), unit: self.unit.clone(), bodies: self.bodies.clone(), positions: vec![], normals: vec![], index: vec![], faces: vec![], edges: vec![], warnings: self.warnings.clone() };
        let r = |x: f64| ((x * 1e4).round() / 1e4) as f32;
        let mut bare = 0;
        let smooth = self.smooth_neighbours();
        for (i, f) in self.faces.iter().enumerate() {
            let start = o.index.len();
            let m = self.mesh_unrolled(f).or_else(|| self.mesh_free(f));
            if let Some(m) = &m {
                let base = (o.positions.len() / 3) as u32;
                for (p, n) in m.pos.iter().zip(&m.normal) {
                    o.positions.extend(p.map(r));
                    o.normals.extend(n.map(r));
                }
                for t in &m.tri {
                    let out = facing(m.pos[t[0]], m.pos[t[1]], m.pos[t[2]]);
                    let n = add(m.normal[t[0]], add(m.normal[t[1]], m.normal[t[2]]));
                    let t = if dot(out, n) < 0.0 { [t[0], t[2], t[1]] } else { *t };
                    o.index.extend(t.map(|k| base + k as u32));
                }
            } else {
                bare += 1;
            }
            let (kind, area, reason) = match &f.unrolled {
                Ok(u) => (u.dev.kind(), Some(u.area), None),
                Err(e) => ("curved", None, Some(e.clone())),
            };
            o.faces.push(FaceView { body: f.body, start, count: o.index.len() - start, kind, area, reason, color: f.color, smooth: smooth[i].clone() });
        }
        if bare > 0 {
            o.warnings.push(format!("{bare} face(s) are shown by their edges only"));
        }
        o.edges = self.used_edges().map(|e| e.coarse.iter().flat_map(|&k| e.pts[k].map(r)).collect()).collect();
        o
    }

    fn used_edges(&self) -> impl Iterator<Item = &super::Edge> {
        let mut used = vec![false; self.edges.len()];
        for &(e, _) in self.faces.iter().flat_map(|f| f.loops.iter().flatten()) {
            used[e] = true;
        }
        self.edges.iter().zip(used).filter(|x| x.1).map(|x| x.0)
    }

    /// Faces that go on over an edge without a kink (5° or less).
    fn smooth_neighbours(&self) -> Vec<Vec<usize>> {
        let mut uses = vec![Vec::new(); self.edges.len()];
        for (i, f) in self.faces.iter().enumerate() {
            for &(e, _) in f.loops.iter().flatten() {
                uses[e].push(i);
            }
        }
        let grids: Vec<std::cell::OnceCell<Grid>> = self.faces.iter().map(|_| Default::default()).collect();
        let normal = |i: usize, p: V3| {
            let f = &self.faces[i];
            match &f.unrolled {
                Ok(u) => Some(mul(u.dev.normal(u.dev.param(p, None)), if u.outward { 1.0 } else { -1.0 })),
                Err(_) => {
                    let s = f.surf.as_ref()?;
                    let (u, v, _) = s.refine(p, grids[i].get_or_init(|| Grid::new(s)).seed(p));
                    Some(mul(s.normal(u, v)?, if f.outward { 1.0 } else { -1.0 }))
                }
            }
        };
        let mut out = vec![Vec::new(); self.faces.len()];
        for (e, u) in uses.iter().enumerate() {
            let [a, b] = u[..] else { continue };
            let p = &self.edges[e].pts;
            let flat = a != b
                && [p.len() / 4, p.len() / 2, 3 * p.len() / 4].iter().all(|&k| {
                    let q = if p.len() == 2 { mul(add(p[0], p[1]), 0.5) } else { p[k] };
                    match (normal(a, q), normal(b, q)) {
                        // Sides of surface models may point either way.
                        (Some(x), Some(y)) => dot(x, y).abs() > 0.9962,
                        _ => false,
                    }
                });
            if flat && !out[a].contains(&b) {
                out[a].push(b);
                out[b].push(a);
            }
        }
        out
    }

    /// Lines along a direction of the pattern, on the faces: pairs of 3D points.
    pub fn fibre_lines(&self, place: &[(usize, Affine)], deg: f64, spacing: f64) -> Vec<f32> {
        let (s, c) = deg.to_radians().sin_cos();
        let mut out = Vec::new();
        for (i, t) in place {
            let f = &self.faces[*i];
            let Ok(u) = &f.unrolled else { continue };
            let Some(m) = self.mesh_unrolled(f) else { continue };
            for tri in &m.tri {
                let p: [(f64, f64, V3); 3] = tri.map(|k| {
                    let q = u.dev.param(m.pos[k], Some(u.mid));
                    let q = t.apply(u.dev.flat(q));
                    (q.x * c + q.y * s, q.y * c - q.x * s, m.pos[k])
                });
                let (lo, hi) = p.iter().fold((f64::MAX, f64::MIN), |a, q| (a.0.min(q.1), a.1.max(q.1)));
                // A triangle over the seam of a closed surface has no single place.
                if hi - lo > 1e5 * spacing {
                    continue;
                }
                let mut k = (lo / spacing).ceil();
                while k * spacing <= hi {
                    let y = k * spacing;
                    let mut hit: Vec<V3> = Vec::new();
                    for j in 0..3 {
                        let (a, b) = (p[j], p[(j + 1) % 3]);
                        if (a.1 <= y) != (b.1 <= y) {
                            hit.push(add(a.2, mul(sub(b.2, a.2), (y - a.1) / (b.1 - a.1))));
                        }
                    }
                    if let [a, b] = hit[..] {
                        out.extend(a.iter().chain(&b).map(|x| *x as f32));
                    }
                    k += 1.0;
                }
            }
        }
        out
    }
}
