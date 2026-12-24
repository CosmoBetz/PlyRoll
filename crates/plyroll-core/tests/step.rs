//! STEP import against OpenCascade's measurements of the same shapes
//! (tests/data/step, written by make.py).

use plyroll_core::geom::{FlattenMode, Path, Pt, signed_area};
use plyroll_core::step::{Flat, Model};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Deserialize)]
struct Truth {
    kind: String,
    area: f64,
    centroid: [f64; 3],
    edges: Vec<f64>,
}

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/step")
}
fn load(name: &str) -> Model {
    Model::load(&dir().join(format!("{name}.step"))).unwrap()
}
fn truth() -> BTreeMap<String, Vec<Truth>> {
    serde_json::from_str(&std::fs::read_to_string(dir().join("truth.json")).unwrap()).unwrap()
}
fn area(p: &Path) -> f64 {
    signed_area(&p.flatten(0.0005, FlattenMode::Inscribed)).abs()
}
fn net(f: &Flat) -> f64 {
    area(&f.outer) - f.holes.iter().map(area).sum::<f64>()
}

/// Every face of every file: same area and edge lengths as OpenCascade, and
/// refused exactly when it is curved in two directions.
#[test]
fn faces_measure_as_in_opencascade() {
    for (name, faces) in truth() {
        let m = load(&name);
        assert_eq!(m.face_count(), faces.len(), "{name}: faces");
        // Areas are summed over chords at most 0.5 µm off the curve; OpenCascade's own are good to about 3e-5.
        let slack = |t: &Truth| 5e-4 * t.edges.iter().sum::<f64>() + 3e-5 * t.area;
        let mut left: Vec<&Truth> = faces.iter().collect();
        for i in 0..m.face_count() {
            let mut lens = m.edge_lengths(i);
            lens.sort_by(f64::total_cmp);
            let same = |t: &&Truth| t.edges.len() == lens.len() && t.edges.iter().zip(&lens).all(|(a, b)| (a - b).abs() < 2e-3);
            let (a, _, why) = m.face_info(i);
            let k = left
                .iter()
                .position(|t| same(t) && (why.is_some() || (t.area - a).abs() < slack(t)))
                .unwrap_or_else(|| panic!("{name} face {i}: area {a:.3}, edges {lens:.3?}, {why:?} is not in OpenCascade's list"));
            let t = left.remove(k);
            let bent = t.kind == "SPHERE" || name == "saddle";
            assert_eq!(why.is_some(), bent, "{name} face {i} ({}, at {:?}): {why:?}", t.kind, t.centroid);
            if !bent {
                let f = m.flatten(&[i], false, 0.01).unwrap_or_else(|e| panic!("{name} face {i}: {e}"));
                assert!((net(&f) - t.area).abs() < 0.02 * lens.iter().sum::<f64>() * 0.5 + 3e-5 * t.area, "{name} face {i}: pattern {} is not {}", net(&f), t.area);
                let _: Pt = f.outer.start();
            }
        }
    }
}

fn normal(p: [[f64; 3]; 3]) -> [f64; 3] {
    let s = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let (u, v) = (s(p[1], p[0]), s(p[2], p[0]));
    [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f64>().sqrt()
}
/// Middle of a pattern's outline points, well inside for the shapes used here.
fn inside(f: &Flat) -> Pt {
    let p = f.outer.flatten(1.0, FlattenMode::Inscribed);
    p.iter().fold(Pt::new(0.0, 0.0), |s, q| s.add(*q)).scale(1.0 / p.len() as f64)
}

/// The pattern must never be the mirror image of what is seen: three points
/// counter-clockwise on the pattern are counter-clockwise on the model, seen
/// from the chosen side, and as far apart. For every face, from both sides.
#[test]
fn patterns_are_not_mirrored() {
    for name in ["plate", "plate_inch", "sector", "sector_nurbs", "tube", "cone", "bracket", "extruded", "surface", "assembly"] {
        let m = load(name);
        for i in 0..m.face_count() {
            let out = m.face_info(i).1.unwrap();
            for from_inside in [false, true] {
                let f = m.flatten(&[i], from_inside, 0.01).unwrap();
                let c = inside(&f);
                let at = |x: f64, y: f64| m.point_on(i, &f.place[0].1, c.add(Pt::new(x, y))).unwrap();
                let (o, x, y) = (at(0.0, 0.0), at(0.01, 0.0), at(0.0, 0.01));
                let n = normal([o, x, y]);
                // On a curved face compare with the normal at that spot: walk there from the middle.
                assert!((dist(o, x) - 0.01).abs() < 1e-6 && (dist(o, y) - 0.01).abs() < 1e-6, "{name} face {i}: stretched");
                let up = f.source.up;
                assert!((dot(up, out) - if from_inside { -1.0 } else { 1.0 }).abs() < 1e-9);
                if m.flatten(&[i], false, 0.01).unwrap().place.len() == 1 && dot(n, up).abs() > 1e-6 {
                    assert!(dot(n, up) > 0.0, "{name} face {i} inside={from_inside}: mirrored");
                }
            }
        }
    }
}

/// x of the pattern is the model's X, also for a part turned in an assembly.
#[test]
fn pattern_x_is_model_x() {
    for name in ["plate", "bracket", "surface", "sector", "assembly", "extruded"] {
        let m = load(name);
        for i in 0..m.face_count() {
            let f = m.flatten(&[i], false, 0.01).unwrap();
            let c = inside(&f);
            let at = |x: f64, y: f64| m.point_on(i, &f.place[0].1, c.add(Pt::new(x, y))).unwrap();
            let k = if f.source.axis == 'X' { 0 } else { 1 };
            let (o, x, y) = (at(0.0, 0.0), at(0.01, 0.0), at(0.0, 0.01));
            // Flat faces only: there the direction is the same everywhere.
            let flat = f.outer.verts.len() > 2 && (dist(at(20.0, 0.0), o) - 20.0).abs() < 1e-9 && (dist(at(0.0, 20.0), o) - 20.0).abs() < 1e-9;
            if flat {
                assert!((y[k] - o[k]).abs() < 1e-9, "{name} face {i}: y of the pattern leans along {}", f.source.axis);
                assert!(x[k] - o[k] > 0.0009, "{name} face {i}: x of the pattern is not along {}", f.source.axis);
            }
        }
    }
}

fn face(m: &Model, area: f64) -> usize {
    // The last of its kind: on the bracket, the outer side.
    (0..m.face_count()).rev().find(|&i| (m.face_info(i).0 - area).abs() < 0.5).unwrap_or_else(|| panic!("no face of {area} mm²: {:?}", (0..m.face_count()).map(|i| m.face_info(i).0).collect::<Vec<_>>()))
}

#[test]
fn flange_bend_and_web_are_one_ply() {
    let m = load("bracket");
    // Outer side: flange 120 × 200 less the 13 mm bend and a Ø 24 hole, the bend, the web.
    let bend = 13.0 * std::f64::consts::FRAC_PI_2 * 200.0;
    let (a, b, c) = (face(&m, 107.0 * 200.0 - std::f64::consts::PI * 144.0), face(&m, bend), face(&m, 67.0 * 200.0));
    for order in [[a, b, c], [c, b, a], [b, c, a]] {
        let f = m.flatten(&order, false, 0.01).unwrap();
        let len = 107.0 + 67.0 + 13.0 * std::f64::consts::FRAC_PI_2;
        // One rectangle of four lines with one round hole: joints leave no trace.
        assert_eq!(f.outer.verts.len(), 4, "{:?}", f.outer);
        assert!((area(&f.outer) - len * 200.0).abs() < 0.01);
        assert_eq!((f.holes.len(), f.holes[0].verts.len()), (1, 2));
        assert!((area(&f.holes[0]) - std::f64::consts::PI * 144.0).abs() < 0.05);
        assert!(!f.cut_open);
        assert_eq!(f.place.len(), 3);
        // The same faces give the same pattern, whichever was picked first.
        let g = m.flatten(&[a, b, c], false, 0.01).unwrap();
        assert!(f.outer.verts.iter().all(|v| g.outer.verts.iter().any(|w| v.p.dist(w.p) < 1e-6)));
        assert!(f.holes[0].verts.iter().all(|v| g.holes[0].verts.iter().any(|w| v.p.dist(w.p) < 1e-6)));
    }
    let e = m.flatten(&[a, c], false, 0.01).unwrap_err();
    assert!(e.message.contains("not connected"), "{e}");
}

#[test]
fn separate_surfaces_join_where_they_touch() {
    let m = load("surface");
    let (a, b) = (face(&m, 120.0 * 90.0), face(&m, 50.0 * std::f64::consts::FRAC_PI_2 * 90.0));
    for (set, inside) in [([a, b], false), ([a, b], true), ([b, a], false)] {
        let f = m.flatten(&set, inside, 0.01).unwrap();
        assert_eq!(f.outer.verts.len(), 4);
        assert!((area(&f.outer) - (120.0 + 50.0 * std::f64::consts::FRAC_PI_2) * 90.0).abs() < 0.01);
    }
}

#[test]
fn what_does_not_lie_flat_is_refused() {
    // Three sides of a box and their bends close round the corner.
    let m = load("corner");
    let (top, front, side) = (face(&m, 4800.0), face(&m, 4000.0), face(&m, 3000.0));
    let bends = m.view().faces.iter().enumerate().filter(|(_, f)| f.kind == "cylinder" && [top, front, side].iter().filter(|s| f.smooth.contains(s)).count() == 2).map(|x| x.0).collect::<Vec<_>>();
    assert_eq!(bends.len(), 3);
    assert!(m.flatten(&[top, front, bends[0], bends[1], bends[2], side], false, 0.01).unwrap_err().message.contains("corner"));
    // All sides: the floor has rounded corners, which the bends cannot follow flat.
    let all: Vec<usize> = (0..m.face_count()).filter(|&i| m.face_info(i).2.is_none()).collect();
    let e = m.flatten(&all, false, 0.01).unwrap_err();
    assert!(e.message.contains("curved edge"), "{e}");
    // A flange along a curve.
    let m = load("curved_flange");
    let (top, wall) = (face(&m, std::f64::consts::PI * 2500.0), face(&m, 50.0 * std::f64::consts::PI * 30.0));
    let e = m.flatten(&[top, wall], false, 0.01).unwrap_err();
    assert!(e.message.contains("curved edge"), "{e}");
    assert_eq!(e.faces.len(), 2);
    // Curved in two directions.
    let m = load("saddle");
    let e = m.flatten(&[0], false, 0.01).unwrap_err();
    assert!(e.message.contains("two directions"), "{e}");
}

#[test]
fn a_tube_is_cut_open() {
    let m = load("tube");
    let f = m.flatten(&[face(&m, 80.0 * std::f64::consts::PI * 200.0)], false, 0.01).unwrap();
    assert!(f.cut_open);
    assert_eq!(f.outer.verts.len(), 4);
    assert!(f.holes.is_empty());
}

/// Written anew the entity numbers differ; the faces are found by their measures.
#[test]
fn faces_are_found_again() {
    for name in ["plate", "sector", "bracket", "surface", "assembly", "cone", "tube"] {
        let (m, n) = (load(name), load(name));
        for i in 0..m.face_count() {
            for inside in [false, true] {
                let f = m.flatten(&[i], inside, 0.01).unwrap();
                let (set, side) = n.locate(&f.source).unwrap_or_else(|| panic!("{name} face {i} is lost"));
                let g = n.flatten(&set, !side, 0.01).unwrap();
                assert_eq!((f.outer, f.holes), (g.outer, g.holes), "{name} face {i}");
            }
        }
    }
    // The same plate in inches is the same shape; another part is not.
    let f = load("plate").flatten(&[3], false, 0.01).unwrap();
    assert!(load("plate_inch").locate(&f.source).is_some());
    assert!(load("bracket").locate(&f.source).is_none());
}

/// Every face shows, wound outwards, with about the right area.
#[test]
fn every_face_is_drawn() {
    for (name, faces) in truth() {
        let v = load(&name).view();
        assert!(v.warnings.is_empty(), "{name}: {:?}", v.warnings);
        let p = |i: u32| std::array::from_fn::<f64, 3, _>(|k| v.positions[i as usize * 3 + k] as f64);
        let total: f64 = v.index.chunks(3).map(|t| normal([p(t[0]), p(t[1]), p(t[2])])).map(|n| dot(n, n).sqrt() / 2.0).sum();
        let want: f64 = faces.iter().map(|f| f.area).sum();
        assert!((total / want - 1.0).abs() < 0.01, "{name}: {total} of {want} mm²");
        // Outward triangles enclose a positive volume.
        let vol: f64 = v.index.chunks(3).map(|t| { let q = [p(t[0]), p(t[1]), p(t[2])]; dot(q[0], normal([[0.0; 3], q[1], q[2]])) / 6.0 }).sum();
        assert!(vol > 0.0 || ["saddle", "surface"].contains(&name.as_str()), "{name}: volume {vol}");
    }
}

/// Fibre lines lie on the model and run along the pattern direction.
#[test]
fn fibre_lines_follow_the_faces() {
    let m = load("bracket");
    let bend = 13.0 * std::f64::consts::FRAC_PI_2 * 200.0;
    let set = [face(&m, bend), face(&m, 67.0 * 200.0)];
    let f = m.flatten(&set, false, 0.01).unwrap();
    let l = m.fibre_lines(&f.place, 30.0, 10.0);
    assert!(l.len() > 60);
    let total: f64 = l.chunks(6).map(|c| dist([c[0] as f64, c[1] as f64, c[2] as f64], [c[3] as f64, c[4] as f64, c[5] as f64])).sum();
    // Lines every 10 mm cover the area.
    assert!((total * 10.0 / net(&f) - 1.0).abs() < 0.03, "{} of {}", total * 10.0, net(&f));
}
