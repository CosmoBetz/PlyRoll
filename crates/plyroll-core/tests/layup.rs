//! Layup order and the plybook made from it.

use plyroll_core::export::{cut_order, placed_path};
use plyroll_core::geom::{BBox, FlattenMode};
use plyroll_core::job::{load_materials, read_job_csv};
use plyroll_core::layup::{BookNest, BookStep, LayupState, LayupStatus, Step};
use plyroll_core::model::{Layout, Material, Placement, PlyShape, Variant};
use plyroll_core::project::{JobSettings, NestResult, Project, RefPick};
use plyroll_core::plybook::PrintNest;
use plyroll_core::report::{OutputOptions, ReportMeta, RunInfo, write_outputs};
use std::collections::BTreeSet;
use std::path::PathBuf;

fn demo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/demo")
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("plyroll-lay-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn ud() -> Material {
    load_materials(&demo().join("materials.toml")).unwrap().into_iter().find(|m| m.name == "UD-T700-150").unwrap()
}

fn project(material: Material, sets: u32) -> Project {
    let rows = read_job_csv(&demo().join("job.csv")).unwrap();
    let mut p = Project::from_job("demo", &rows, Default::default()).unwrap().0;
    let ids: Vec<u64> = p.plies.iter().map(|p| p.id).collect();
    p.set_reference(&ids, &RefPick::Confirm).unwrap();
    p.set_job(JobSettings { material: Some(material), sets, ..Default::default() }).unwrap();
    p
}

fn kit(k: &str) -> Option<String> {
    Some(k.into())
}

fn state(p: &Project, k: &Option<String>) -> LayupState {
    p.layup_states().into_iter().find(|s| s.kit == *k).unwrap()
}

fn steps(s: &LayupState) -> Vec<Step> {
    s.items.iter().map(|i| i.step.clone()).collect()
}

fn confirm_all(p: &mut Project) {
    for s in p.layup_states() {
        p.confirm_layup(&s.kit, true).unwrap();
    }
}

/// Every copy on its own 1 m stretch of roll, back to front, fibre along the roll.
fn spread(plies: &[PlyShape], material: &Material) -> Layout {
    let mut placements = Vec::new();
    for (s, p) in plies.iter().enumerate() {
        for (v, var) in p.variants.iter().enumerate() {
            for copy in 1..=var.qty {
                placements.push(Placement { shape_idx: s, variant_idx: v, copy, rotation_deg: -p.fibre_deg(var), tx: 0.0, ty: 0.0 });
            }
        }
    }
    let n = placements.len();
    for (i, pl) in placements.iter_mut().enumerate() {
        let b = BBox::of(&placed_path(&plies[pl.shape_idx].shape.outer, pl).flatten(0.1, FlattenMode::Enclosing));
        pl.tx = 1000.0 * (n - i) as f64 - b.min.x;
        pl.ty = material.edge_trim - b.min.y;
    }
    Layout { material: material.clone(), placements, used_length: 1000.0 * (n + 2) as f64, sections: vec![] }
}

fn nested(p: &Project) -> NestResult {
    let input = p.nest_input(None).unwrap();
    let layout = spread(&input.plies, &input.material);
    NestResult::new(input, layout, RunInfo { seed: 1, ..Default::default() })
}

#[test]
fn an_order_is_confirmed_by_the_user_and_falls_back_to_check_when_plies_change() {
    let mut p = project(ud(), 1);
    let a = kit("A");
    let s = state(&p, &a);
    assert_eq!(s.status, LayupStatus::Unset);
    assert!(s.items.iter().all(|i| !i.added) && s.changes.is_empty());
    assert_eq!(s.plies, s.items.len());

    // Moving a ply saves the order but does not confirm it.
    let mut order = steps(&s);
    let last = order.pop().unwrap();
    order.insert(0, last);
    order.insert(2, Step::Work { text: "  Debulk\n10 min ".into() });
    p.set_layup(&a, order.clone(), " Clean tool ").unwrap();
    order[2] = Step::Work { text: "Debulk 10 min".into() };
    let s = state(&p, &a);
    assert_eq!((s.status, s.notes.as_str()), (LayupStatus::Check, "Clean tool"));
    assert_eq!(steps(&s), order);

    p.confirm_layup(&a, true).unwrap();
    assert_eq!(state(&p, &a).status, LayupStatus::Ok);
    assert_eq!(state(&p, &kit("B")).status, LayupStatus::Unset, "kits are confirmed one by one");

    // A note does not undo that; another order does.
    if let Step::Ply { note, .. } = &mut order[0] {
        *note = "against the flange".into();
    }
    p.set_layup(&a, order.clone(), "Clean tool twice").unwrap();
    assert_eq!(state(&p, &a).status, LayupStatus::Ok);
    let mut other = order.clone();
    other.swap(0, 5);
    p.set_layup(&a, other, "").unwrap();
    assert_eq!(state(&p, &a).status, LayupStatus::Check);
    p.set_layup(&a, order.clone(), "").unwrap();
    p.confirm_layup(&a, true).unwrap();

    // One ply more: listed at the end as new. One less: dropped. Back: confirmed again.
    let rib = p.plies[0].id;
    let before = p.plies[0].variants.clone();
    let mut v = before.clone();
    v[0].qty += 1;
    p.set_variants(&[rib], &v).unwrap();
    let s = state(&p, &a);
    assert_eq!(s.status, LayupStatus::Check);
    assert!(s.items.last().unwrap().added);
    assert_eq!(s.items.iter().filter(|i| i.added).count(), 1);
    assert_eq!(s.changes, ["rib 0° ×1 added at the end"]);
    v[0].qty -= 2;
    p.set_variants(&[rib], &v).unwrap();
    let s = state(&p, &a);
    assert_eq!((s.status, s.changes), (LayupStatus::Check, vec!["rib 0° ×1 removed".to_string()]));
    p.set_variants(&[rib], &before).unwrap();
    let s = state(&p, &a);
    assert_eq!(s.status, LayupStatus::Ok);
    assert_eq!(steps(&s), order);

    // A changed angle is a different ply.
    v = before.clone();
    v[1].angle_deg = 30.0;
    p.set_variants(&[rib], &v).unwrap();
    assert_eq!(state(&p, &a).changes, ["rib +30° ×2 added at the end", "rib +45° ×2 removed"]);
    // Removing the shape, too.
    p.remove(&[rib]);
    let s = state(&p, &a);
    assert_eq!(s.status, LayupStatus::Check);
    assert!(s.items.iter().all(|i| !matches!(i.step, Step::Ply { ply, .. } if ply == rib)));
}

#[test]
fn an_order_must_hold_exactly_the_plies_of_its_kit() {
    let mut p = project(ud(), 1);
    let a = kit("A");
    let all = steps(&state(&p, &a));
    let msg = |r: anyhow::Result<()>| r.unwrap_err().to_string();
    assert!(msg(p.set_layup(&a, all[1..].to_vec(), "")).contains("missing"));
    let mut twice = all.clone();
    twice.push(all[0].clone());
    assert!(msg(p.set_layup(&a, twice, "")).contains("more"));
    let other = steps(&state(&p, &kit("B")));
    assert!(p.set_layup(&a, other, "").is_err(), "another kit's plies");
    let mut blank = all.clone();
    blank.push(Step::Work { text: " ".into() });
    assert!(p.set_layup(&a, blank, "").is_err());
    assert!(p.set_layup(&kit("Z"), vec![], "").is_err() && p.confirm_layup(&None, true).is_err());
    assert!(p.layups.is_empty(), "nothing saved by a refused change");
}

#[test]
fn the_order_never_makes_a_nest_out_of_date_and_is_saved() {
    let mut p = project(ud(), 1);
    p.result = Some(nested(&p));
    assert!(p.freshness().unwrap().fresh);
    let mut order = steps(&state(&p, &kit("A")));
    order.reverse();
    p.set_layup(&kit("A"), order.clone(), "notes").unwrap();
    confirm_all(&mut p);
    let job = JobSettings { plybook: true, ..p.job.clone() };
    p.set_job(job).unwrap();
    assert!(p.freshness().unwrap().fresh);

    let f = tmp("save").join("p.plyroll");
    p.save(&f).unwrap();
    let q = Project::load(&f).unwrap();
    assert_eq!(q.layups, p.layups);
    assert!(q.job.plybook && q.freshness().unwrap().fresh);
    assert!(q.layup_states().iter().all(|s| s.status == LayupStatus::Ok));
    assert_eq!(steps(&state(&q, &kit("A"))), order);

    // A project without any of this writes no new fields.
    let plain = serde_json::to_string(&project(ud(), 1)).unwrap();
    assert!(!plain.contains("layups") && !plain.contains("plybook"));
}

/// Two sets on a narrow roll (split plies), a ply listed twice at one angle
/// (once split, once not), plies without a kit, and a mirrored ply.
fn awkward() -> Project {
    let mut p = project(Material { roll_width: 250.0, ..ud() }, 2);
    let v = |angle_deg, qty, kit: Option<&str>| Variant { angle_deg, qty, kit: kit.map(Into::into), split: None, material: None };
    let (rib, gusset, patch) = (p.plies[0].id, p.plies[1].id, p.plies[3].id);
    p.set_variants(&[rib], &[v(0.0, 2, Some("A")), v(45.0, 1, Some("A")), v(0.0, 1, Some("B")), v(0.0, 3, Some("A"))]).unwrap();
    p.set_variants(&[gusset], &[v(0.0, 1, None), v(0.0, 0, Some("A")), v(90.0, 2, None)]).unwrap();
    // The same angle once cut in two and once whole.
    let halves = plyroll_core::split::Split::Auto { overlap: 0.0, pieces: Some(2) };
    p.set_variants(&[patch], &[Variant { split: Some(halves), ..v(0.0, 2, Some("B")) }, v(0.0, 1, Some("B"))]).unwrap();
    p.auto_split(None).unwrap();
    assert!(p.plies.iter().any(|x| x.shape.mirrored_on_import));
    p
}

#[test]
fn the_plybook_names_every_cut_ply_once() {
    let mut p = awkward();
    // Not project order: every kit back to front, with work in between.
    for s in p.layup_states() {
        let mut order = steps(&s);
        order.reverse();
        order.insert(1, Step::Work { text: "Debulk".into() });
        p.set_layup(&s.kit, order, "").unwrap();
    }
    let r = nested(&p);
    assert!(p.plybook(&[(&r).into()]).unwrap_err().to_string().contains("not confirmed"));
    confirm_all(&mut p);
    let book = p.plybook(&[(&r).into()]).unwrap();
    assert_eq!(book.sets, 2);
    assert_eq!(book.kits.iter().map(|k| k.kit.as_deref()).collect::<Vec<_>>(), [Some("A"), Some("B"), None]);

    let order = cut_order(&r.plies, &r.layout);
    let states = p.layup_states();
    let mut seen = BTreeSet::new();
    let (mut split, mut whole) = (0, 0);
    for (k, s) in book.kits.iter().zip(&states) {
        assert_eq!(k.steps.len(), s.items.len());
        let mut no = 0;
        for (b, item) in k.steps.iter().zip(&s.items) {
            let (b, ply, angle) = match (b, &item.step) {
                (BookStep::Ply(b), Step::Ply { ply, angle_deg, .. }) => (b, *ply, *angle_deg),
                (BookStep::Work(a), Step::Work { text }) => {
                    assert_eq!(a, text);
                    continue;
                }
                x => panic!("{x:?}"),
            };
            no += 1;
            assert_eq!(b.no, no);
            if b.pieces.len() > 1 { split += 1 } else { whole += 1 }
            for (i, piece) in b.pieces.iter().enumerate() {
                assert_eq!(piece.cuts.len(), 2);
                if b.pieces.len() > 1 {
                    let name = &r.plies[piece.shape_idx].shape.name;
                    assert!(name.ends_with(&format!("[{}/{}]", i + 1, b.pieces.len())), "{name}");
                }
                for &cut in &piece.cuts {
                    assert!(seen.insert(cut), "cut {cut} used twice");
                    // The cut ply is the step's shape, at its angle, from its kit.
                    let pl = &r.layout.placements[order[cut - 1]];
                    let v = &r.plies[pl.shape_idx].variants[pl.variant_idx];
                    assert_eq!((pl.shape_idx, r.ply_ids[pl.shape_idx]), (piece.shape_idx, ply));
                    assert_eq!((v.angle_deg, &v.kit), (angle, &k.kit));
                }
            }
            // The pieces laid together are cut from the same copy.
            for set in 0..2 {
                let copies: BTreeSet<u32> = b.pieces.iter().map(|q| r.layout.placements[order[q.cuts[set] - 1]].copy).collect();
                assert_eq!(copies.len(), 1, "{} {angle}", b.name);
            }
        }
    }
    assert_eq!(seen, (1..=r.layout.placements.len()).collect(), "every cut ply is in the plybook");
    assert!(split > 0 && whole > 0, "{split} split, {whole} whole");

    // A nest that does not match the project is refused, never printed.
    let mut short = r.layout.clone();
    short.placements.pop();
    assert!(p.plybook(&[BookNest { layout: &short, ..BookNest::from(&r) }]).is_err());
    let mut q = p.clone();
    q.job.sets = 1;
    assert!(q.plybook(&[(&r).into()]).is_err());
    let mut wrong = r.ply_ids.clone();
    wrong[0] = *r.ply_ids.last().unwrap();
    assert_ne!(wrong, r.ply_ids);
    assert!(p.plybook(&[BookNest { ply_ids: &wrong, ..BookNest::from(&r) }]).is_err());
}

#[test]
fn the_plybook_is_exported_with_the_cut_files_and_removed_with_them() {
    let mut p = awkward();
    confirm_all(&mut p);
    let r = nested(&p);
    assert!(r.summary.verification.ok, "{:?}", r.summary.verification.issues);
    let dir = tmp("export");
    let meta = ReportMeta { job: "Demo ü".into(), date: "2026-12-24 10:00 UTC".into(), roll: None };
    let book = p.plybook(&[(&r).into()]).unwrap();
    let write = |opts: &OutputOptions, summary| write_outputs(&dir, &r.plies, &r.layout, summary, &r.run, &[], &meta, opts).unwrap();
    let with = OutputOptions { plybook: Some(book), ..Default::default() };
    let f = dir.join("plybook.pdf");
    assert!(write(&with, &r.summary).contains(&f));
    let pdf = std::fs::read(&f).unwrap();
    assert!(pdf.starts_with(b"%PDF-") && pdf.trim_ascii_end().ends_with(b"%%EOF"));
    let pat = b"/Type /Page";
    let pages = pdf.windows(pat.len() + 1).filter(|w| &w[..pat.len()] == pat && w[pat.len()] != b's').count();
    // Per kit: a sheet for each of the two sets and at least one page of drawings.
    assert!(pages >= 9, "pages: {pages}");

    // Long notes take more pages instead of being cut short.
    let mut long = p.clone();
    let notes: String = (1..=60).map(|i| format!("check {i}\n")).collect();
    let order = steps(&state(&long, &kit("A")));
    long.set_layup(&kit("A"), order, &notes).unwrap();
    let count = |q: &Project| {
        let book = q.plybook(&[(&r).into()]).unwrap();
        let pdf = plyroll_core::plybook::plybook_pdf(&book, &[PrintNest { plies: &r.plies, layout: &r.layout, run: &r.run, meta: &meta }]);
        pdf.windows(pat.len() + 1).filter(|w| &w[..pat.len()] == pat && w[pat.len()] != b's').count()
    };
    assert!(count(&long) >= count(&p) + 2, "one more page at least on each set's sheet");

    // Another export without it, or a nest that fails verification, leaves none behind.
    write(&OutputOptions::default(), &r.summary);
    assert!(!f.exists());
    write(&with, &r.summary);
    let mut failed = r.summary.clone();
    failed.verification.ok = false;
    write(&with, &failed);
    assert!(!f.exists());
    std::fs::remove_dir_all(&dir).ok();
}

/// The shape app/src/lib/types.ts relies on (LayupState, LayupStep).
#[test]
fn json_for_the_app() {
    let mut p = project(ud(), 1);
    let id = p.plies[0].id;
    p.remove(&p.plies.iter().map(|x| x.id).filter(|&x| x != id).collect::<Vec<_>>());
    p.set_variants(&[id], &[Variant { angle_deg: 45.0, qty: 1, kit: None, split: None, material: None }]).unwrap();
    let sent = r#"[{"kind":"work","text":"Film"},{"kind":"ply","ply":ID,"angle_deg":45,"note":"n"}]"#.replace("ID", &id.to_string());
    p.set_layup(&None, serde_json::from_str(&sent).unwrap(), "x").unwrap();
    let v = serde_json::to_value(p.layup_states()).unwrap();
    let want = serde_json::json!([{
        "kit": null, "status": "check", "plies": 1, "notes": "x", "changes": [],
        "items": [
            { "step": { "kind": "work", "text": "Film" }, "added": false },
            { "step": { "kind": "ply", "ply": id, "angle_deg": 45.0, "note": "n" }, "added": false }
        ]
    }]);
    assert_eq!(v, want);
    // A step without a note may leave it out.
    let bare = format!(r#"[{{"kind":"ply","ply":{id},"angle_deg":45}}]"#);
    p.set_layup(&None, serde_json::from_str(&bare).unwrap(), "").unwrap();
}
