//! Writes the 3D demo of the browser preview (app/src/mock/demo-model.json):
//! `cargo run -p plyroll-core --example step_mock > app/src/mock/demo-model.json`
use plyroll_core::project::{Project, RefPick};
use plyroll_core::step::Model;
use plyroll_core::view::{flat_view, model_plies, project_view};

fn main() {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/step/bracket.step");
    let m = Model::load(&file).unwrap();
    let mut v = m.view();
    v.file = "bracket.step".into();
    // Patterns for a few picks, both sides, and each as a ply at 0° = x.
    let mut flats = Vec::new();
    let sets: Vec<Vec<usize>> = (0..m.face_count()).map(|i| vec![i]).chain([vec![5, 7], vec![7, 8], vec![5, 7, 8], vec![1, 2], vec![2, 4], vec![1, 2, 4], vec![5, 8]]).collect();
    for faces in sets {
        for inside in [false, true] {
            let r = m.flatten(&faces, inside, 0.01);
            let mut p = Project::new("x");
            let ply = r.as_ref().ok().map(|f| {
                let id = p.add_step_ply(&m, f, &m.suggest_name(&faces)).unwrap();
                p.set_reference(&[id], &RefPick::DrawingX).unwrap();
                let on = model_plies(&p, &m).remove(0);
                p.plies[0].reference = None;
                p.plies[0].confirmed = false;
                serde_json::json!({ "ply": project_view(&p).remove(0), "lines": on.lines.iter().map(|x| (x * 10.0).round() / 10.0).collect::<Vec<_>>() })
            });
            let pattern = match &r {
                Ok(f) => serde_json::json!({ "flat": flat_view(&m, &faces, f) }),
                Err(e) => serde_json::json!({ "refused": e }),
            };
            flats.push(serde_json::json!({ "faces": faces, "inside": inside, "pattern": pattern, "ply": ply }));
        }
    }
    println!("{}", serde_json::json!({ "view": v, "flats": flats }));
}
