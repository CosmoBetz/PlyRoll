//! Plies from a STEP file in a project: saving, reloading, nesting input, export.

use plyroll_core::geom::{FlattenMode, signed_area};
use plyroll_core::model::Variant;
use plyroll_core::project::{ImportSettings, PlyStatus, Project, RefPick};
use plyroll_core::step::Model;
use plyroll_core::view::model_plies;
use std::path::{Path, PathBuf};

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/step").join(name)
}
fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("plyroll-step-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn face(m: &Model, area: f64) -> usize {
    (0..m.face_count()).rev().find(|&i| (m.face_info(i).0 - area).abs() < 0.5).unwrap()
}
fn area(p: &Project, id: u64) -> f64 {
    let s = &p.ply(id).unwrap().shape;
    let a = |p: &plyroll_core::geom::Path| signed_area(&p.flatten(0.001, FlattenMode::Inscribed)).abs();
    a(&s.outer) - s.holes.iter().map(a).sum::<f64>()
}
const FLANGE: f64 = 107.0 * 200.0 - 144.0 * std::f64::consts::PI;
const WEB: f64 = 67.0 * 200.0;

/// A project with the bracket's flange, web, and flange + bend + web.
fn bracket(dir: &Path) -> (Project, PathBuf, [u64; 3]) {
    let file = dir.join("part.step");
    std::fs::copy(data("bracket.step"), &file).unwrap();
    let m = Model::load(&file).unwrap();
    let bend = face(&m, 13.0 * std::f64::consts::FRAC_PI_2 * 200.0);
    let (flange, web) = (face(&m, FLANGE), face(&m, WEB));
    let mut p = Project::new("bracket");
    let mut add = |faces: &[usize], name: &str| {
        let f = m.flatten(faces, false, 0.01).unwrap();
        p.add_step_ply(&m, &f, name).unwrap()
    };
    let ids = [add(&[flange], "flange"), add(&[web], "web"), add(&[flange, bend, web], "wrap")];
    for id in ids {
        assert_eq!(p.ply(id).unwrap().status(), PlyStatus::Unset, "0° must be set by the user");
    }
    p.set_reference(&ids, &RefPick::DrawingX).unwrap();
    p.set_variants(&ids, &[Variant { angle_deg: 45.0, qty: 2, kit: None, split: None, material: None }]).unwrap();
    (p, file, ids)
}

#[test]
fn reload_keeps_what_is_the_same_and_flags_the_rest() {
    let dir = temp("reload");
    let (mut p, file, ids) = bracket(&dir);
    let before = p.clone();
    let rep = p.reload().unwrap();
    assert_eq!((rep.unchanged, rep.changed, rep.added), (3, 0, 0), "{:?}", rep.warnings);
    assert_eq!(serde_json::to_string(&p.plies).unwrap(), serde_json::to_string(&before.plies).unwrap());

    // The same part after a design change: other entity numbers and a larger hole in the flange.
    std::fs::copy(data("bracket_changed.step"), &file).unwrap();
    let rep = p.reload().unwrap();
    assert_eq!((rep.unchanged, rep.changed, rep.added), (1, 2, 0), "{:?}", rep.warnings);
    assert_eq!(p.plies.len(), 3);
    let status = ids.map(|i| p.ply(i).unwrap().status());
    assert_eq!(status, [PlyStatus::Check, PlyStatus::Ok, PlyStatus::Check]);
    assert!((area(&p, ids[0]) - FLANGE).abs() < 0.1, "the old outline stays until new faces are picked");
    assert!(p.ply(ids[0]).unwrap().note.as_deref().unwrap().contains("pick them again"));
    assert!(p.nest_input(None).is_err(), "a flagged ply must block nesting");

    // Picked again: new outline, same name, angles and id.
    let m = Model::load(&file).unwrap();
    let f = m.flatten(&[face(&m, 107.0 * 200.0 - 225.0 * std::f64::consts::PI)], false, 0.01).unwrap();
    p.repick_step_ply(ids[0], &m, &f).unwrap();
    let ply = p.ply(ids[0]).unwrap();
    assert_eq!((ply.shape.name.as_str(), ply.total_qty(), ply.status()), ("flange", 2, PlyStatus::Check));
    assert!((area(&p, ids[0]) - (107.0 * 200.0 - 225.0 * std::f64::consts::PI)).abs() < 0.1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn saves_as_version_2_with_relative_paths() {
    let dir = temp("save");
    let (p, file, ids) = bracket(&dir);
    let out = dir.join("bracket.plyroll");
    p.save(&out).unwrap();
    let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(raw["version"], 2);
    assert_eq!(raw["plies"][0]["shape"]["source_file"], "part.step");
    let mut q = Project::load(&out).unwrap();
    assert_eq!(q.ply(ids[2]).unwrap().step, p.ply(ids[2]).unwrap().step);
    assert_eq!(q.reload().unwrap().unchanged, 3);
    // Without the model the plies stay as they are.
    std::fs::remove_file(&file).unwrap();
    let rep = q.reload().unwrap();
    assert!(rep.warnings[0].contains("not found"), "{:?}", rep.warnings);
    assert_eq!(q.ply(ids[0]).unwrap().status(), PlyStatus::Ok);
    std::fs::remove_dir_all(dir).unwrap();
}

/// DXF settings must not touch STEP plies, which carry their own unit.
#[test]
fn import_settings_are_for_dxf() {
    let dir = temp("settings");
    let (mut p, _, ids) = bracket(&dir);
    let dxf = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/demo/samples/rib.dxf");
    p.import_files(&[dxf]).unwrap();
    let want = area(&p, ids[0]);
    let s: ImportSettings = serde_json::from_value(serde_json::json!({ "units": "cm" })).unwrap();
    let rep = p.set_import(s).unwrap();
    assert_eq!((rep.unchanged, rep.rescaled), (3, 1), "{rep:?}");
    assert_eq!(area(&p, ids[0]), want);
    assert_eq!(p.ply(ids[0]).unwrap().status(), PlyStatus::Ok);
    let src = p.sources();
    assert_eq!(src.iter().map(|s| s.file_units.clone().unwrap()).collect::<Vec<_>>(), ["mm", "mm"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_model_is_not_imported_like_a_drawing() {
    let mut p = Project::new("x");
    let e = p.import_files(&[data("plate.step")]).unwrap_err().to_string();
    assert!(e.contains("3D view"), "{e}");
    assert!(p.plies.is_empty());
}

/// 0° on the model: set along the pattern's x, the lines run along model X,
/// also after the ply is mirrored.
#[test]
fn zero_degrees_shows_on_the_model() {
    let dir = temp("lines");
    let (mut p, file, ids) = bracket(&dir);
    let m = Model::load(&file).unwrap();
    for mirrored in [false, true] {
        p.set_mirrored(&ids, mirrored).unwrap();
        for deg in [0.0, 30.0] {
            p.set_reference(&ids[..1], &RefPick::Angle { deg }).unwrap();
            let v = model_plies(&p, &m);
            assert_eq!(v.len(), 3);
            assert_eq!((v[0].faces.len(), v[2].faces.len()), (1, 3));
            assert_eq!(v[0].inside, mirrored);
            for l in v[0].lines.chunks(6) {
                // The flange faces down: seen from below, y of the pattern is −Y of the model.
                let (dx, dy) = ((l[3] - l[0]) as f64, (l[4] - l[1]) as f64);
                let want = if mirrored { deg } else { -deg };
                assert!(((dy / dx).atan().to_degrees() - want).abs() < 0.1 || dx.hypot(dy) < 0.5, "{want}: {l:?}");
                assert!(l[2].abs() < 1e-4 && l[5].abs() < 1e-4);
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
