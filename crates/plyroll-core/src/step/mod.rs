//! STEP import: reads the faces of a 3D model and unrolls picked faces into a
//! flat ply. Only surfaces that lie flat without stretch are accepted; a face
//! curved in two directions needs draping and is refused with the reason.

mod loops;
mod mesh;
mod nurbs;
mod unroll;

use crate::geom::{Affine, Path, Pt, Vtx, bulge_from_sweep, find_self_intersection, signed_area};
use anyhow::{Context, Result, bail};
use loops::{Loop, points};
use nurbs::{Curve, Place, Surface, V3, add, cross, dist, dot, mul, sub, unit};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path as FsPath, PathBuf};
use step_io::scene::{Face as StepFace, Scene};
use step_io::{Orientation, model as m};
use unroll::Dev;

pub use mesh::ModelView;

/// Two unrolled faces must agree on their shared edge this well, mm.
const JOIN_TOL: f64 = 0.02;

pub fn is_step(file: &FsPath) -> bool {
    file.extension().is_some_and(|e| ["step", "stp", "p21"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// How a picked face is found again after the STEP file was written anew:
/// entity numbers change, so by its measures (mm).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FacePrint {
    pub area: f64,
    pub perimeter: f64,
    /// Centre of its boundary lines.
    pub at: [f64; 3],
}

impl FacePrint {
    fn matches(&self, o: &FacePrint) -> bool {
        let close = |a: f64, b: f64| (a - b).abs() <= 0.02 + 1e-5 * a.abs().max(b.abs());
        close(self.perimeter, o.perimeter) && (self.area - o.area).abs() <= 0.02 * self.perimeter.max(1.0) + 1e-5 * self.area && dist(self.at, o.at) <= 0.02
    }
}

/// Where a ply came from in a STEP file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepRef {
    pub faces: Vec<FacePrint>,
    /// The side the pattern is seen from: a direction out of the first face.
    pub up: [f64; 3],
    /// The model axis along x of the pattern: 'X', or 'Y' where X points out of the surface.
    pub axis: char,
}

/// Why faces cannot become a ply, and which ones are to blame.
#[derive(Clone, Debug, Serialize)]
pub struct Refusal {
    pub message: String,
    pub faces: Vec<usize>,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Refusal {}

fn refuse<T>(message: impl Into<String>, faces: &[usize]) -> std::result::Result<T, Refusal> {
    Err(Refusal { message: message.into(), faces: faces.to_vec() })
}

/// Picked faces, laid flat.
#[derive(Clone, Debug)]
pub struct Flat {
    pub outer: Path,
    pub holes: Vec<Path>,
    pub source: StepRef,
    /// Per face: its own pattern to the ply's.
    pub place: Vec<(usize, Affine)>,
    /// For each picked face, whether its inner side is seen.
    pub inside: Vec<bool>,
    /// A closed tube or cone was cut open along one line.
    pub cut_open: bool,
}

struct Edge {
    pts: Vec<V3>,
    /// Points kept for display (indices into `pts`).
    coarse: Vec<usize>,
}

struct Face {
    body: usize,
    /// The surface's own normal points out of the face.
    outward: bool,
    surf: Option<Surface>,
    /// (edge, direction) in the order of the boundary.
    loops: Vec<Vec<(usize, bool)>>,
    /// Loops that are a single point, such as a cone's tip.
    tips: usize,
    color: Option<[f32; 3]>,
    unrolled: std::result::Result<Unrolled, String>,
}

/// A face that lies flat: loops in its own pattern, the outer one first and
/// counter-clockwise, seen from the side `dev.normal` points to.
struct Unrolled {
    dev: Dev,
    loops: Vec<Loop>,
    area: f64,
    /// `dev.normal` points out of the face.
    outward: bool,
    /// Middle of the face, surface coordinates.
    mid: Pt,
}

impl Unrolled {
    /// Seen from outside the face (or from inside).
    fn seen(&self, outside: bool) -> (Vec<Loop>, Affine) {
        let mut l = self.loops.clone();
        if self.outward == outside {
            return (l, Affine::rot_trans(0.0, 0.0, 0.0));
        }
        let mirror = Affine::mirror_x();
        for l in &mut l {
            for q in l.iter_mut().flat_map(|i| &mut i.q) {
                *q = mirror.apply(*q);
            }
            loops::reverse(l);
        }
        (l, mirror)
    }
    fn normal_out(&self) -> V3 {
        mul(self.dev.normal(self.mid), if self.outward { 1.0 } else { -1.0 })
    }
}

pub struct Model {
    pub file: PathBuf,
    pub bodies: Vec<String>,
    pub warnings: Vec<String>,
    /// Length unit named in the file.
    pub unit: Option<String>,
    faces: Vec<Face>,
    edges: Vec<Edge>,
    prints: Vec<Option<FacePrint>>,
    size: f64,
}

/// Length unit of a STEP file, for the list of sources.
pub fn file_unit(file: &FsPath) -> Result<String> {
    Ok(read(file)?.0.scene().units().length.map_or_else(|| "none".into(), |u| unit_name(&u)))
}

fn unit_name(u: &step_io::scene::Unit) -> String {
    let mm = u.to_si * 1000.0;
    for (k, n) in [(1.0, "mm"), (10.0, "cm"), (1000.0, "m"), (25.4, "inch"), (304.8, "ft")] {
        if (mm / k - 1.0).abs() < 1e-6 {
            return n.into();
        }
    }
    u.name.to_lowercase()
}

fn read(file: &FsPath) -> Result<(step_io::StepModel, step_io::Report)> {
    let f = std::fs::File::open(file).with_context(|| format!("cannot open {}", file.display()))?;
    step_io::read(f).map_err(|e| anyhow::anyhow!("cannot read STEP {}: {e}", file.display()))
}

/// Points along an edge, dense enough for 0.5 µm between chord and curve.
fn sample(c: &Curve, from: f64, to: f64, out: &mut Vec<V3>) {
    for (a, b) in c.spans() {
        let (a, b) = (a.max(from), b.min(to));
        if b - a <= 1e-14 * (to - from).abs() {
            continue;
        }
        let mut n = if c.degree() == 1 { 1 } else { 16 };
        let pts = loop {
            let pts: Vec<V3> = (0..=n).map(|k| c.at(a + (b - a) * k as f64 / n as f64)).collect();
            let off = (0..n).map(|k| {
                let mid = c.at(a + (b - a) * (k as f64 + 0.5) / n as f64);
                dist(mid, mul(add(pts[k], pts[k + 1]), 0.5))
            });
            if c.degree() == 1 || n >= 1024 || off.fold(0.0, f64::max) < 5e-4 {
                break pts;
            }
            n *= 2;
        };
        out.extend_from_slice(if out.is_empty() { &pts } else { &pts[1..] });
    }
}

fn edge_points(e: &step_io::scene::Edge, at: &Place) -> Option<Vec<V3>> {
    let n = e.to_nurbs()?;
    let c = Curve::new(n.degree, &n.control_points, &n.weights, &n.knots, at)?;
    let (v0, v1) = (at.apply(e.start()?.point()?.xyz()), at.apply(e.end()?.point()?.xyz()));
    let (t0, t1) = c.domain();
    let mut pts = Vec::new();
    if dist(v0, v1) < 1e-6 && dist(c.at(t0), v0) > 1e-4 {
        // A closed curve starts at its own origin; turn it to start at the vertex.
        let mut all = Vec::new();
        sample(&c, t0, t1, &mut all);
        let n = all.len().max(64) * 4;
        let mut t = (0..=n).map(|k| t0 + (t1 - t0) * k as f64 / n as f64).min_by(|&a, &b| dist(c.at(a), v0).total_cmp(&dist(c.at(b), v0)))?;
        for _ in 0..30 {
            let (p, d) = c.eval(t);
            t = (t + dot(sub(v0, p), d) / dot(d, d).max(1e-300)).clamp(t0, t1);
        }
        sample(&c, t, t1, &mut pts);
        let mut rest = Vec::new();
        sample(&c, t0, t, &mut rest);
        pts.extend_from_slice(rest.get(1..)?);
    } else {
        sample(&c, t0, t1, &mut pts);
    }
    let ok = pts.len() > 1 && pts.iter().flatten().all(|x| x.is_finite()) && dist(pts[0], v0) < 0.05 && dist(*pts.last()?, v1) < 0.05;
    ok.then_some(pts)
}

/// Few points for display: small gap to the curve and at most 15° per step.
fn coarse(p: &[V3], tol: f64) -> Vec<usize> {
    let mut keep = vec![0];
    let mut i = 0;
    while i + 1 < p.len() {
        let fits = |j: usize| {
            let Some(d) = unit(sub(p[j], p[i])) else { return false };
            let off = |q: V3| dist(sub(q, p[i]), mul(d, dot(sub(q, p[i]), d)));
            let step = (j - i).div_ceil(16);
            let turn = match (unit(sub(p[i + 1], p[i])), unit(sub(p[j], p[j - 1]))) {
                (Some(a), Some(b)) => dot(a, b) > 0.96,
                _ => true,
            };
            turn && (i + 1..j).step_by(step).all(|k| off(p[k]) <= tol)
        };
        let mut j = i + 1;
        let mut step = 1;
        while j + step < p.len() && fits(j + step) {
            j += step;
            step *= 2;
        }
        while step > 0 {
            if j + step < p.len() && fits(j + step) {
                j += step;
            }
            step /= 2;
        }
        keep.push(j);
        i = j;
    }
    keep
}

struct Reader<'a> {
    scene: &'a Scene<'a>,
    model: Model,
    seen: HashSet<m::EntityKey>,
    unread_edges: usize,
}

impl Reader<'_> {
    fn walk(&mut self, def: &step_io::scene::ProductDef, at: Place, depth: usize) {
        let name = def.product().and_then(|p| real_name(p.name()).map(str::to_string)).unwrap_or_else(|| stem(&self.model.file));
        for s in def.solids() {
            let faces: Vec<_> = s.faces().collect();
            self.body(real_name(s.name()).unwrap_or(&name), &faces, &at);
        }
        for s in def.surface_models() {
            let faces: Vec<_> = s.faces().collect();
            self.body(real_name(s.name()).unwrap_or(&name), &faces, &at);
        }
        if depth > 32 {
            return;
        }
        for o in def.occurrences() {
            let Some(child) = o.definition() else { continue };
            match o.transform().and_then(|t| t.matrix()) {
                Some(t) => self.walk(&child, at.after(&t), depth + 1),
                None => {
                    let n = child.product().map(|p| p.name().to_string()).unwrap_or_default();
                    self.model.warnings.push(format!("the position of '{n}' in the assembly could not be read; it is left out"));
                }
            }
        }
    }

    fn body(&mut self, name: &str, faces: &[StepFace], at: &Place) {
        if faces.is_empty() {
            return;
        }
        let body = self.model.bodies.len();
        self.model.bodies.push(name.to_string());
        let mut edges: HashMap<m::EntityKey, Option<usize>> = HashMap::new();
        for f in faces {
            self.seen.insert(f.key());
            let mut problem: Option<String> = None;
            let (mut loops, mut tips, mut bounds) = (Vec::new(), 0, 0);
            for b in f.bounds() {
                bounds += 1;
                if b.vertex().is_some() {
                    tips += 1;
                    continue;
                }
                let mut l = Vec::new();
                for (e, o) in b.oriented_edges() {
                    let id = *edges.entry(e.key()).or_insert_with(|| {
                        let pts = edge_points(&e, at)?;
                        self.model.edges.push(Edge { pts, coarse: Vec::new() });
                        Some(self.model.edges.len() - 1)
                    });
                    match id {
                        Some(id) => l.push((id, o == Orientation::Forward)),
                        None => {
                            self.unread_edges += 1;
                            problem = Some("one of its edges could not be read".into());
                        }
                    }
                }
                if b.orientation() == Orientation::Reversed {
                    l.reverse();
                    for e in &mut l {
                        e.1 = !e.1;
                    }
                }
                if l.len() != edge_count(self.scene.model(), &b) {
                    problem = Some("part of its boundary could not be read".into());
                }
                loops.push(l);
            }
            if Some(bounds) != bound_count(self.scene.model(), f) {
                problem = Some("part of its boundary could not be read".into());
            }
            let ends = |&(e, fwd): &(usize, bool)| {
                let p = &self.model.edges[e].pts;
                if fwd { (p[0], p[p.len() - 1]) } else { (p[p.len() - 1], p[0]) }
            };
            if loops.iter().any(|l| (0..l.len()).any(|i| dist(ends(&l[i]).1, ends(&l[(i + 1) % l.len()]).0) > 0.05)) {
                problem = Some("its boundary has a gap".into());
            }
            let surf = f.to_nurbs().and_then(|n| Surface::new(&n, at));
            if surf.is_none() {
                problem = Some("its surface could not be read".into());
            }
            let color = f.color().or_else(|| f.solid().and_then(|s| s.color())).map(|c| [c.red as f32, c.green as f32, c.blue as f32]);
            let unrolled = Err(problem.unwrap_or_default());
            self.model.faces.push(Face { body, outward: f.orientation() == Orientation::Forward, surf, loops, tips, color, unrolled });
        }
    }
}

/// A name someone gave, not one an exporter filled in.
fn real_name(n: &str) -> Option<&str> {
    let n = n.trim();
    let junk = n.is_empty() || n.eq_ignore_ascii_case("none") || n.starts_with("Open CASCADE");
    (!junk).then_some(n)
}

fn stem(file: &FsPath) -> String {
    file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "part".into())
}

fn bound_count(model: &step_io::StepModel, f: &StepFace) -> Option<usize> {
    match f.key() {
        m::EntityKey::AdvancedFace(i) => Some(model[i].bounds.len()),
        m::EntityKey::FaceSurface(i) => Some(model[i].bounds.len()),
        _ => None,
    }
}

fn edge_count(model: &step_io::StepModel, b: &step_io::scene::Bound) -> usize {
    let r = match b.key() {
        m::EntityKey::FaceBound(i) => &model[i].bound,
        m::EntityKey::FaceOuterBound(i) => &model[i].bound,
        _ => return usize::MAX,
    };
    match r {
        m::LoopRef::EdgeLoop(i) => model[*i].edge_list.len(),
        _ => usize::MAX,
    }
}

impl Model {
    pub fn load(file: &FsPath) -> Result<Model> {
        let (data, report) = read(file)?;
        let scene = data.scene();
        let mut warnings = Vec::new();
        let length = scene.units().length;
        let k = match &length {
            Some(u) => u.to_si * 1000.0,
            None => {
                warnings.push("the file names no length unit; read as mm".into());
                1.0
            }
        };
        if !(k.is_finite() && k > 0.0) {
            bail!("{} has no usable length unit", file.display());
        }
        let model = Model { file: file.to_path_buf(), bodies: vec![], warnings, unit: length.as_ref().map(unit_name), faces: vec![], edges: vec![], prints: vec![], size: 1.0 };
        let mut r = Reader { scene: &scene, model, seen: HashSet::new(), unread_edges: 0 };
        let top = Place::scale(k);
        for d in scene.root_definitions() {
            r.walk(&d, top, 0);
        }
        if r.model.faces.is_empty() {
            // No product tree: take the geometry as it stands.
            let own = stem(file);
            for s in scene.all_solids() {
                r.body(real_name(s.name()).unwrap_or(&own), &s.faces().collect::<Vec<_>>(), &top);
            }
            for s in scene.all_surface_models() {
                r.body(real_name(s.name()).unwrap_or(&own), &s.faces().collect::<Vec<_>>(), &top);
            }
        }
        if r.model.faces.is_empty() {
            r.body(&stem(file), &scene.all_faces().collect::<Vec<_>>(), &top);
        }
        let lost = scene.all_faces().filter(|f| !r.seen.contains(&f.key())).count();
        if lost > 0 {
            r.model.warnings.push(format!("{lost} face(s) belong to no part in the file and are not shown"));
        }
        let unread = r.unread_edges;
        let mut model = r.model;
        if model.faces.is_empty() {
            bail!("{} has no faces PlyRoll can read (solids or surfaces are needed, not a mesh or wires)", file.display());
        }
        if unread > 0 {
            model.warnings.push(format!("{unread} edge(s) could not be read; the faces at them cannot be used"));
        }
        if !report.dropped.is_empty() {
            let why: BTreeSet<String> = report.dropped.iter().map(|d| d.1.to_string()).collect();
            let list: Vec<String> = why.iter().take(3).cloned().collect();
            model.warnings.push(format!("{} entries of the file could not be read: {}{}", report.dropped.len(), list.join("; "), if why.len() > 3 { "; …" } else { "" }));
        }
        model.join_open_edges();
        model.unroll_all();
        model.prints = (0..model.faces.len()).map(|i| model.print(i)).collect();
        model.size = model.extent();
        let tol = (model.size * 1e-4).clamp(0.005, 0.5);
        for e in &mut model.edges {
            e.coarse = coarse(&e.pts, tol);
        }
        Ok(model)
    }

    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    fn extent(&self) -> f64 {
        let (mut a, mut b) = ([f64::MAX; 3], [f64::MIN; 3]);
        for p in self.edges.iter().flat_map(|e| &e.pts) {
            for i in 0..3 {
                a[i] = a[i].min(p[i]);
                b[i] = b[i].max(p[i]);
            }
        }
        if a[0] > b[0] { 1.0 } else { dist(a, b) }
    }

    /// Surface models often have an edge of their own on each side of a joint:
    /// two free edges on the same line become one.
    fn join_open_edges(&mut self) {
        let mut uses = vec![0usize; self.edges.len()];
        for &(e, _) in self.faces.iter().flat_map(|f| f.loops.iter().flatten()) {
            uses[e] += 1;
        }
        let key = |p: V3| p.map(|x| (x / 0.05).floor() as i64);
        let mid = |e: &Edge| {
            // Halfway along by length, so both edges give the same point.
            let total: f64 = e.pts.windows(2).map(|w| dist(w[0], w[1])).sum();
            let mut left = total / 2.0;
            for w in e.pts.windows(2) {
                let d = dist(w[0], w[1]);
                if d >= left && d > 0.0 {
                    return (add(w[0], mul(sub(w[1], w[0]), left / d)), total);
                }
                left -= d;
            }
            (e.pts[0], total)
        };
        let mut cells: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
        let mut same: HashMap<usize, (usize, bool)> = HashMap::new();
        for i in (0..self.edges.len()).filter(|&i| uses[i] == 1) {
            let (p, total) = mid(&self.edges[i]);
            let c = key(p);
            let (a, b) = (self.edges[i].pts[0], self.edges[i].pts[self.edges[i].pts.len() - 1]);
            let found = (0..27).find_map(|n| {
                let c = [c[0] + n % 3 - 1, c[1] + n / 3 % 3 - 1, c[2] + n / 9 - 1];
                cells.get(&c)?.iter().copied().find_map(|j| {
                    let (q, t) = mid(&self.edges[j]);
                    let (x, y) = (self.edges[j].pts[0], self.edges[j].pts[self.edges[j].pts.len() - 1]);
                    let near = |p, q| dist(p, q) < 0.02;
                    if !near(p, q) || (t - total).abs() > 0.02 || same.values().any(|s| s.0 == j) {
                        return None;
                    }
                    if near(a, x) && near(b, y) { Some((j, true)) } else { (near(a, y) && near(b, x)).then_some((j, false)) }
                })
            });
            match found {
                Some(j) => {
                    same.insert(i, j);
                }
                None => cells.entry(c).or_default().push(i),
            }
        }
        for u in self.faces.iter_mut().flat_map(|f| f.loops.iter_mut().flatten()) {
            if let Some(&(j, fwd)) = same.get(&u.0) {
                *u = (j, u.1 == fwd);
            }
        }
    }

    fn edge_run(&self, e: usize, fwd: bool) -> Vec<V3> {
        let mut p = self.edges[e].pts.clone();
        if !fwd {
            p.reverse();
        }
        p
    }

    fn unroll_all(&mut self) {
        for i in 0..self.faces.len() {
            if matches!(&self.faces[i].unrolled, Err(e) if e.is_empty()) {
                let u = self.unroll(&self.faces[i]);
                self.faces[i].unrolled = u;
            }
        }
    }

    fn unroll(&self, f: &Face) -> std::result::Result<Unrolled, String> {
        let surf = f.surf.as_ref().ok_or("its surface could not be read")?;
        if f.loops.is_empty() {
            return Err("it has no outline (a closed shape such as a ball or ring)".into());
        }
        let raw: Vec<Vec<(usize, bool, Vec<V3>)>> = f.loops.iter().map(|l| l.iter().map(|&(e, fwd)| (e, fwd, self.edge_run(e, fwd))).collect()).collect();
        let boundary: Vec<V3> = raw.iter().flatten().flat_map(|e| e.2.iter().step_by((e.2.len() / 12).max(1)).copied()).collect();
        let mut samples = mesh::samples(surf, None);
        let mut dev = Dev::detect(surf, &samples, &boundary);
        if dev.is_none() {
            // A free-form surface may go on beyond the face; only the face matters.
            samples = mesh::samples(surf, Some(&boundary));
            dev = Dev::detect(surf, &samples, &boundary);
        }
        let dev = dev.ok_or("it is curved in two directions, so it does not lie flat without stretch. That needs draping, which PlyRoll cannot do yet")?;
        let tip = if f.tips > 0 { dev.apex() } else { None };
        let mut loops = loops::build(&raw, &|p, prev| dev.param(p, prev), [dev.period(), None], tip.or(dev.apex()))?;
        let mid = centroid(&points(&loops[0]));
        for q in loops.iter_mut().flatten().flat_map(|i| &mut i.q) {
            *q = dev.flat(*q);
        }
        let mut area = 0.0;
        for (i, l) in loops.iter_mut().enumerate() {
            let a = signed_area(&points(l));
            if (a > 0.0) != (i == 0) {
                loops::reverse(l);
            }
            area += if i == 0 { a.abs() } else { -a.abs() };
        }
        if area <= 1e-6 {
            return Err("it has no area".into());
        }
        let (p, n) = samples.iter().max_by(|a, b| dot(a.1, a.1).total_cmp(&dot(b.1, b.1))).copied().ok_or("its surface could not be read")?;
        let agrees = dot(dev.normal(dev.param(p, None)), n) > 0.0;
        Ok(Unrolled { dev, loops, area, outward: agrees == f.outward, mid })
    }

    fn print(&self, i: usize) -> Option<FacePrint> {
        let u = self.faces[i].unrolled.as_ref().ok()?;
        let (mut len, mut at) = (0.0, [0.0; 3]);
        let mut seen = HashSet::new();
        for &(e, _) in self.faces[i].loops.iter().flatten() {
            // A seam runs along the face twice; where it lies is up to the CAD program.
            if self.faces[i].loops.iter().flatten().filter(|x| x.0 == e).count() > 1 || !seen.insert(e) {
                continue;
            }
            for w in self.edges[e].pts.windows(2) {
                let d = dist(w[0], w[1]);
                len += d;
                at = add(at, mul(add(w[0], w[1]), d / 2.0));
            }
        }
        (len > 0.0).then(|| FacePrint { area: u.area, perimeter: len, at: mul(at, 1.0 / len) })
    }

    /// Finds the faces of a ply again and which side it is seen from.
    pub fn locate(&self, r: &StepRef) -> Option<(Vec<usize>, bool)> {
        let hits: Vec<Vec<usize>> = r.faces.iter().map(|f| (0..self.prints.len()).filter(|&i| self.prints[i].is_some_and(|p| p.matches(f))).collect()).collect();
        // Where two parts touch, both have such a face: stay on one body.
        let side = |i: usize| self.faces[i].unrolled.as_ref().map(|u| dot(u.normal_out(), r.up)).unwrap_or(0.0);
        for &first in hits.first()? {
            let body = self.faces[first].body;
            let mut set = Vec::new();
            for h in &hits {
                let free = |i: &&usize| !set.contains(*i);
                let Some(&i) = h.iter().filter(free).find(|&&i| self.faces[i].body == body).or_else(|| h.iter().find(free)) else { break };
                set.push(i);
            }
            if set.len() == hits.len() && side(first).abs() > 0.5 {
                return Some((set, side(first) > 0.0));
            }
        }
        None
    }

    /// Lays connected faces flat as one ply, seen from outside the first
    /// face, or from inside when `inside`.
    pub fn flatten(&self, faces: &[usize], inside: bool, curve_tol: f64) -> std::result::Result<Flat, Refusal> {
        let set: BTreeSet<usize> = faces.iter().copied().collect();
        let Some(&first) = faces.first() else { return refuse("pick at least one face", &[]) };
        if set.len() != faces.len() || set.iter().any(|&i| i >= self.faces.len()) {
            return refuse("no such face", &[]);
        }
        let mut un: BTreeMap<usize, &Unrolled> = BTreeMap::new();
        for &i in &set {
            match &self.faces[i].unrolled {
                Ok(u) => {
                    un.insert(i, u);
                }
                Err(e) => return refuse(format!("{} face cannot be used: {e}.", if set.len() == 1 { "This" } else { "One" }), &[i]),
            }
        }
        // Everything is placed from the largest face, whatever was clicked first.
        let Some(root) = set.iter().copied().max_by(|a, b| un[a].area.total_cmp(&un[b].area).then(b.cmp(a))) else { return refuse("pick at least one face", &[]) };
        let mut uses: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for &i in &set {
            for &(e, _) in self.faces[i].loops.iter().flatten() {
                uses.entry(e).or_default().push(i);
            }
        }
        if let Some((_, v)) = uses.iter().find(|(_, v)| v.len() > 2) {
            return refuse("more than two of these faces meet at one edge.", v);
        }
        let shared: BTreeMap<usize, (usize, usize)> = uses.iter().filter(|(_, v)| v.len() == 2 && v[0] != v[1]).map(|(&e, v)| (e, (v[0], v[1]))).collect();

        let spread = |root_outside: bool| -> std::result::Result<BTreeMap<usize, Placed>, Refusal> {
            let mut done: BTreeMap<usize, Placed> = BTreeMap::new();
            let (l, base) = un[&root].seen(root_outside);
            done.insert(root, Placed { loops: l, t: base, outside: root_outside });
            let mut queue = VecDeque::from([root]);
            while let Some(i) = queue.pop_front() {
                // Longest joint first: it fixes the direction best.
                let mut next: Vec<(usize, usize)> = shared.iter().filter_map(|(&e, &(a, b))| if a == i { Some((e, b)) } else { (b == i).then_some((e, a)) }).collect();
                let long = |e: usize| self.edges[e].pts.windows(2).map(|w| dist(w[0], w[1])).sum::<f64>();
                next.sort_by(|a, b| long(b.0).total_cmp(&long(a.0)));
                for (e, j) in next {
                    if done.contains_key(&j) {
                        continue;
                    }
                    let a = find(&done[&i].loops, e);
                    let outside = {
                        let same = done[&i].outside;
                        let b = find(&un[&j].seen(same).0, e);
                        if b.fwd != a.fwd { same } else { !same }
                    };
                    let (mut l, base) = un[&j].seen(outside);
                    let mut b = find(&l, e).q.clone();
                    b.reverse();
                    let Some(t) = rigid(&b, &a.q) else { return refuse("two of these faces meet in a point only.", &[i, j]) };
                    let off = b.iter().zip(&a.q).map(|(p, q)| t.apply(*p).dist(*q)).fold(0.0, f64::max);
                    if off > JOIN_TOL {
                        return refuse("these faces meet along a curved edge that does not lie flat for both, so they cannot be one ply without a cut or draping.", &[i, j]);
                    }
                    for q in l.iter_mut().flatten().flat_map(|i| &mut i.q) {
                        *q = t.apply(*q);
                    }
                    done.insert(j, Placed { loops: l, t: base.then(t), outside });
                    queue.push_back(j);
                }
            }
            Ok(done)
        };
        let mut placed = spread(true)?;
        if placed.len() < set.len() {
            let rest: Vec<usize> = set.iter().copied().filter(|i| !placed.contains_key(i)).collect();
            return refuse("these faces are not connected. Pick faces that share an edge.", &rest);
        }
        if placed[&first].outside == inside {
            placed = spread(false)?;
        }

        // Joints vanish; what is left is the outline.
        let mut gone: BTreeSet<usize> = BTreeSet::new();
        let mut cut_open = placed.values().any(|p| p.loops.iter().flatten().any(|i| i.edge.is_none()))
            || uses.values().any(|v| v.len() == 2 && v[0] == v[1]);
        for (&e, &(i, j)) in &shared {
            let a = find(&placed[&i].loops, e);
            let b = find(&placed[&j].loops, e);
            if a.fwd == b.fwd {
                return refuse("these faces close into a one-sided band.", &[i, j]);
            }
            let mut bq = b.q.clone();
            bq.reverse();
            let gap = bq.iter().zip(&a.q).map(|(p, q)| p.dist(*q)).fold(0.0, f64::max);
            if gap <= JOIN_TOL * 2.0 {
                gone.insert(e);
                continue;
            }
            // A tube closes on itself without turning; a corner does not.
            let dir = |q: &[Pt]| q[q.len() - 1].sub(q[0]);
            let (da, db) = (dir(&a.q), dir(&bq));
            if da.sub(db).len() > JOIN_TOL * 2.0 || bq[0].dist(a.q[0]) < 1.0 {
                return refuse("these faces close round a corner, so they do not lie flat together. Leave one out, or make it a ply of its own.", &[i, j]);
            }
            cut_open = true;
        }
        let mut pieces: Vec<Vec<Pt>> = placed.values().flat_map(|p| p.loops.iter().flatten()).filter(|i| i.edge.is_none_or(|e| !gone.contains(&e))).map(|i| i.q.clone()).collect();
        let mut rings: Vec<Vec<Vec<Pt>>> = Vec::new();
        while let Some(p) = pieces.pop() {
            let start = p[0];
            let mut ring = vec![p];
            loop {
                let last = ring.last().and_then(|p| p.last()).copied().unwrap_or(start);
                let back = last.dist(start);
                let best = (0..pieces.len()).min_by(|&a, &b| pieces[a][0].dist(last).total_cmp(&pieces[b][0].dist(last)));
                match best {
                    Some(k) if pieces[k][0].dist(last) < back => ring.push(pieces.swap_remove(k)),
                    _ if back <= JOIN_TOL * 4.0 => break,
                    _ => return refuse("the outline of these faces does not close.", faces),
                }
            }
            rings.push(ring);
        }
        let dense = |r: &Vec<Vec<Pt>>| -> Vec<Pt> { r.iter().flat_map(|p| p[..p.len() - 1].iter().copied()).collect() };
        let areas: Vec<f64> = rings.iter().map(|r| signed_area(&dense(r))).collect();
        let total: f64 = un.values().map(|u| u.area).sum();
        let sum: f64 = areas.iter().sum();
        let Some(o) = (0..rings.len()).max_by(|&a, &b| areas[a].total_cmp(&areas[b])) else { return refuse("these faces have no outline.", faces) };
        let whole = areas.iter().enumerate().all(|(i, a)| (i == o) == (*a > 0.0));
        if !whole || (sum - total).abs() > 1e-4 * total + 0.05 || find_self_intersection(&thin(&dense(&rings[o]), 0.005)).is_some() {
            return refuse("these faces overlap when laid flat, so they need more than one ply.", faces);
        }

        // Turn the pattern so that x is the model's X axis.
        let u = un[&root];
        let (ex, ey) = u.dev.axes(u.mid);
        let on = |axis: V3| Pt::new(dot(axis, ex), dot(axis, ey));
        let (axis, d) = [('X', [1.0, 0.0, 0.0]), ('Y', [0.0, 1.0, 0.0])].map(|(c, a)| (c, on(a))).into_iter().find(|(_, d)| d.len() > 0.1).unwrap_or(('Y', Pt::new(1.0, 0.0)));
        let t = &placed[&root].t;
        let d = t.apply(d).sub(t.apply(Pt::new(0.0, 0.0)));
        let turn = Affine::rot_trans(-d.y.atan2(d.x).to_degrees(), 0.0, 0.0);
        let (mut x0, mut y0) = (f64::MAX, f64::MAX);
        for p in rings[o].iter().flatten() {
            let p = turn.apply(*p);
            (x0, y0) = (x0.min(p.x), y0.min(p.y));
        }
        let fin = turn.then(Affine::translate(-x0, -y0));
        let path = |r: &Vec<Vec<Pt>>| to_path(&r.iter().map(|p| p.iter().map(|q| fin.apply(*q)).collect()).collect::<Vec<_>>(), curve_tol);
        let outer = path(&rings[o]);
        let holes = rings.iter().enumerate().filter(|(i, _)| *i != o).map(|(_, r)| path(r)).collect();

        let up = mul(un[&first].normal_out(), if inside { -1.0 } else { 1.0 });
        let prints: Option<Vec<FacePrint>> = faces.iter().map(|&i| self.prints[i]).collect();
        let Some(prints) = prints else { return refuse("a face could not be measured.", faces) };
        Ok(Flat { outer, holes, source: StepRef { faces: prints, up, axis }, place: placed.iter().map(|(&i, p)| (i, p.t.then(fin))).collect(), inside: faces.iter().map(|i| !placed[i].outside).collect(), cut_open })
    }

    /// A name for a ply made of these faces.
    pub fn suggest_name(&self, faces: &[usize]) -> String {
        faces.first().map(|&i| self.bodies[self.faces[i].body].clone()).unwrap_or_else(|| "ply".into())
    }

    /// Direction of the view a face is seen from; for tests and the mesh.
    #[doc(hidden)]
    pub fn face_info(&self, i: usize) -> (f64, Option<[f64; 3]>, Option<&str>) {
        match &self.faces[i].unrolled {
            Ok(u) => (u.area, Some(u.normal_out()), None),
            Err(e) => (0.0, None, Some(e)),
        }
    }

    /// 3D point of a position in a ply's pattern on one of its faces.
    #[doc(hidden)]
    pub fn point_on(&self, face: usize, place: &Affine, p: Pt) -> Option<[f64; 3]> {
        let u = self.faces[face].unrolled.as_ref().ok()?;
        let b = invert(place).apply(p);
        Some(u.dev.point(u.dev.unflat(b, u.mid.x)))
    }

    #[doc(hidden)]
    pub fn edge_lengths(&self, i: usize) -> Vec<f64> {
        let edges: BTreeSet<usize> = self.faces[i].loops.iter().flatten().map(|e| e.0).collect();
        edges.into_iter().map(|e| self.edges[e].pts.windows(2).map(|w| dist(w[0], w[1])).sum()).collect()
    }
}

struct Placed {
    loops: Vec<Loop>,
    /// From the face's own pattern.
    t: Affine,
    outside: bool,
}

fn find(l: &[Loop], e: usize) -> loops::Img {
    l.iter().flatten().find(|i| i.edge == Some(e)).cloned().unwrap_or(loops::Img { edge: None, fwd: true, q: vec![Pt::new(0.0, 0.0); 2] })
}

fn invert(t: &Affine) -> Affine {
    let o = t.apply(Pt::new(0.0, 0.0));
    let x = t.apply(Pt::new(1.0, 0.0)).sub(o);
    let y = t.apply(Pt::new(0.0, 1.0)).sub(o);
    // Rigid (maybe mirrored): the inverse is the transpose.
    let mirrored = x.x * y.y - x.y * y.x < 0.0;
    let base = if mirrored { Affine::scale(1.0, -1.0) } else { Affine::scale(1.0, 1.0) };
    // t = base⁻¹-free form: p ↦ R(base p) + o, so p = base(Rᵀ(q − o)).
    Affine::translate(-o.x, -o.y).then(Affine::rot_trans(-x.y.atan2(x.x).to_degrees(), 0.0, 0.0)).then(base)
}

/// Turn and shift that lay points `a` on `b`.
fn rigid(a: &[Pt], b: &[Pt]) -> Option<Affine> {
    let n = a.len().min(b.len()) as f64;
    let mean = |p: &[Pt]| p.iter().fold(Pt::new(0.0, 0.0), |s, q| s.add(*q)).scale(1.0 / n);
    let (ca, cb) = (mean(a), mean(b));
    let (mut c, mut s) = (0.0, 0.0);
    for (p, q) in a.iter().zip(b) {
        let (p, q) = (p.sub(ca), q.sub(cb));
        c += p.x * q.x + p.y * q.y;
        s += p.x * q.y - p.y * q.x;
    }
    if c.hypot(s) < 1e-9 {
        return None;
    }
    Some(Affine::translate(-ca.x, -ca.y).then(Affine::rot_trans(s.atan2(c).to_degrees(), cb.x, cb.y)))
}

fn centroid(p: &[Pt]) -> Pt {
    let a = signed_area(p);
    let (mut x, mut y) = (0.0, 0.0);
    for i in 0..p.len() {
        let (q, r) = (p[i], p[(i + 1) % p.len()]);
        let k = q.x * r.y - r.x * q.y;
        x += (q.x + r.x) * k;
        y += (q.y + r.y) * k;
    }
    if a.abs() < 1e-12 { p[0] } else { Pt::new(x / (6.0 * a), y / (6.0 * a)) }
}

/// Drops points closer than `tol` to the line between those kept (Douglas–Peucker).
fn thin(p: &[Pt], tol: f64) -> Vec<Pt> {
    let mut keep = vec![false; p.len()];
    let mut todo = vec![(0, p.len() - 1)];
    (keep[0], keep[p.len() - 1]) = (true, true);
    while let Some((a, b)) = todo.pop() {
        let d = p[b].sub(p[a]);
        let l = d.len();
        let off = |q: Pt| {
            let r = q.sub(p[a]);
            if l < 1e-12 { r.len() } else { ((r.x * d.y - r.y * d.x) / l).abs() }
        };
        if let Some(k) = (a + 1..b).max_by(|&i, &j| off(p[i]).total_cmp(&off(p[j])))
            && off(p[k]) > tol
        {
            keep[k] = true;
            todo.extend([(a, k), (k, b)]);
        }
    }
    p.iter().zip(keep).filter(|x| x.1).map(|x| *x.0).collect()
}

enum Seg {
    Line(Pt, Pt),
    /// start, end, centre, signed sweep
    Arc(Pt, Pt, Pt, f64),
    Curve(Vec<Pt>),
}

/// Runs of points as straight lines and true arcs where they are, so edges
/// can be picked and cut as one line; other curves within `tol`.
fn to_path(runs: &[Vec<Pt>], tol: f64) -> Path {
    const EXACT: f64 = 1e-4;
    let line = |p: &[Pt]| {
        let (a, d) = (p[0], p[p.len() - 1].sub(p[0]));
        let l = d.len();
        l > 1e-9
            && p.windows(2).all(|w| { let s = w[1].sub(w[0]); s.x * d.x + s.y * d.y >= -1e-9 })
            && p.iter().all(|q| { let r = q.sub(a); ((r.x * d.y - r.y * d.x) / l).abs() < EXACT })
    };
    let arc = |p: &[Pt]| -> Option<(Pt, f64)> {
        if p.len() < 5 {
            return None;
        }
        let closed = p[0].dist(p[p.len() - 1]) < 1e-6;
        let (a, b, c) = if closed { (p[0], p[p.len() / 3], p[2 * p.len() / 3]) } else { (p[0], p[p.len() / 2], p[p.len() - 1]) };
        let (u, v) = (b.sub(a), c.sub(a));
        let det = 2.0 * (u.x * v.y - u.y * v.x);
        if det.abs() < 1e-12 {
            return None;
        }
        let (uu, vv) = (u.x * u.x + u.y * u.y, v.x * v.x + v.y * v.y);
        let o = a.add(Pt::new((v.y * uu - u.y * vv) / det, (u.x * vv - v.x * uu) / det));
        let r = o.dist(a);
        let turn = |p: Pt, q: Pt| { let (p, q) = (p.sub(o), q.sub(o)); (p.x * q.y - p.y * q.x).atan2(p.x * q.x + p.y * q.y) };
        let steps: Vec<f64> = p.windows(2).map(|w| turn(w[0], w[1])).collect();
        let sweep: f64 = steps.iter().sum();
        let ok = p.iter().all(|q| (q.dist(o) - r).abs() < EXACT) && steps.iter().all(|s| s * sweep >= -1e-12) && r < 1e6;
        ok.then_some((o, sweep))
    };
    let mut segs: Vec<Seg> = Vec::new();
    let add_seg = |segs: &mut Vec<Seg>, s: Seg| {
        let joined = match (segs.last(), &s) {
            (Some(Seg::Line(a, b)), Seg::Line(_, c)) => {
                let (d, e) = (c.sub(*a), b.sub(*a));
                let ahead = c.sub(*b);
                (((e.x * d.y - e.y * d.x) / d.len().max(1e-12)).abs() < EXACT * 5.0 && ahead.x * e.x + ahead.y * e.y > 0.0).then_some(Seg::Line(*a, *c))
            }
            (Some(Seg::Arc(a, _, o, s1)), Seg::Arc(_, c, o2, s2)) => {
                let same = o.dist(*o2) < EXACT * 5.0 && (o.dist(*a) - o2.dist(*c)).abs() < EXACT * 5.0 && s1 * s2 > 0.0;
                (same && (s1 + s2).abs() < std::f64::consts::TAU + 1e-6).then_some(Seg::Arc(*a, *c, *o, s1 + s2))
            }
            _ => None,
        };
        match joined {
            Some(j) => {
                segs.pop();
                segs.push(j);
            }
            None => segs.push(s),
        }
    };
    for p in runs.iter().filter(|p| p.len() > 1) {
        let s = if line(p) {
            Seg::Line(p[0], p[p.len() - 1])
        } else if let Some((o, sweep)) = arc(p) {
            Seg::Arc(p[0], p[p.len() - 1], o, sweep)
        } else {
            // Half the tolerance, and never coarser than the drawing import.
            Seg::Curve(thin(p, tol / 2.0))
        };
        if !matches!(&s, Seg::Curve(c) if c.len() == 2 && c[0].dist(c[1]) < 1e-6) {
            add_seg(&mut segs, s);
        }
    }
    // The start of the loop may lie in the middle of a line or arc.
    if segs.len() > 1 {
        let n = segs.len();
        let first = segs.remove(0);
        add_seg(&mut segs, first);
        if segs.len() == n {
            segs.rotate_right(1);
        }
    }
    let mut v: Vec<Vtx> = Vec::new();
    for s in &segs {
        match s {
            Seg::Line(a, _) => v.push(Vtx { p: *a, bulge: 0.0 }),
            Seg::Curve(p) => v.extend(p[..p.len() - 1].iter().map(|&p| Vtx { p, bulge: 0.0 })),
            Seg::Arc(a, _, o, sweep) => {
                let n = (sweep.abs() / (std::f64::consts::PI + 1e-9)).ceil().max(1.0);
                let r = a.sub(*o);
                for k in 0..n as usize {
                    let (s, c) = (sweep * k as f64 / n).sin_cos();
                    v.push(Vtx { p: o.add(Pt::new(r.x * c - r.y * s, r.x * s + r.y * c)), bulge: bulge_from_sweep(sweep / n) });
                }
            }
        }
    }
    Path::new(v, true)
}

/// Outward direction of a triangle.
fn facing(a: V3, b: V3, c: V3) -> V3 {
    cross(sub(b, a), sub(c, a))
}
