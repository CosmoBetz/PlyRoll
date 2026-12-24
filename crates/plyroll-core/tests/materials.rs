//! Several materials in one project: a nest each, one layup and one plybook.

use plyroll_core::export::{cut_order, placed_path};
use plyroll_core::geom::{BBox, FlattenMode};
use plyroll_core::job::{load_materials, read_job_csv};
use plyroll_core::layup::{BookNest, BookStep, LayupState, LayupStatus, Step};
use plyroll_core::model::{Layout, Material, Placement, PlyShape, Variant};
use plyroll_core::project::{JobSettings, NestResult, Project, RefPick};
use plyroll_core::report::{INDEX, JobNest, OutputOptions, ReportMeta, RunInfo, write_job};
use plyroll_core::view::project_view;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn demo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/demo")
}
fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("plyroll-mat-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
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

fn material(name: &str) -> Material {
    load_materials(&demo().join("materials.toml")).unwrap().into_iter().find(|m| m.name == name).unwrap()
}

const UD: &str = "UD-T700-150";
const TWILL: &str = "Twill-200";

fn v(angle_deg: f64, qty: u32, kit: &str, material: Option<&str>) -> Variant {
    Variant { angle_deg, qty, kit: Some(kit.into()), split: None, material: material.map(Into::into) }
}

/// The demo with every ply confirmed, on UD.
fn one_material() -> Project {
    let rows = read_job_csv(&demo().join("job.csv")).unwrap();
    let mut p = Project::from_job("demo", &rows, Default::default()).unwrap().0;
    let ids: Vec<u64> = p.plies.iter().map(|p| p.id).collect();
    p.set_reference(&ids, &RefPick::Confirm).unwrap();
    p.set_job(JobSettings { material: Some(material(UD)), ..Default::default() }).unwrap();
    p
}

/// Two sets on a narrow UD roll and a wide twill one. The first ply (rib) is
/// cut at the same angle, for the same kit, from both.
fn two_materials() -> Project {
    let mut p = one_material();
    p.job.sets = 2;
    p.replace_material(None, Material { roll_width: 250.0, ..material(UD) }).unwrap();
    p.add_material(material(TWILL)).unwrap();
    let (rib, gusset) = (p.plies[0].id, p.plies[1].id);
    p.set_variants(&[rib], &[v(45.0, 2, "A", None), v(45.0, 1, "A", Some(TWILL)), v(0.0, 1, "B", Some(TWILL)), v(45.0, 1, "A", Some(TWILL))]).unwrap();
    p.set_ply_material(&[gusset], TWILL).unwrap();
    p.auto_split(None).unwrap();
    p
}

fn nested_on(p: &Project, name: &str) -> NestResult {
    let input = p.nest_input_on(name).unwrap();
    let layout = spread(&input.plies, &input.material);
    NestResult::new(input, layout, RunInfo { seed: 7, ..Default::default() })
}

fn kit_a(p: &Project) -> LayupState {
    p.layup_states().into_iter().find(|s| s.kit.as_deref() == Some("A")).unwrap()
}

fn steps(s: &LayupState) -> Vec<Step> {
    s.items.iter().map(|i| i.step.clone()).collect()
}

fn confirm_all(p: &mut Project) {
    for s in p.layup_states() {
        p.confirm_layup(&s.kit, true).unwrap();
    }
}

fn step_materials(p: &Project) -> Vec<Option<String>> {
    steps(&kit_a(p)).into_iter().filter_map(|s| if let Step::Ply { material, .. } = s { Some(material) } else { None }).collect()
}

#[test]
fn one_material_is_saved_and_nested_as_before() {
    let mut p = one_material();
    confirm_all(&mut p);
    p.set_results(vec![nested_on(&p, UD)]);
    // Naming the only material on a row says nothing new.
    let print = p.nest_input(None).unwrap().fingerprint;
    let rib = p.plies[0].id;
    let named: Vec<Variant> = p.plies[0].variants.iter().map(|x| Variant { material: Some(UD.into()), ..x.clone() }).collect();
    p.set_variants(&[rib], &named).unwrap();
    assert_eq!(p.nest_input(None).unwrap().fingerprint, print);

    let f = tmp("one").join("p.plyroll");
    p.save(&f).unwrap();
    let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    assert_eq!(json["version"], 1);
    assert!(json["result"].is_object() && json.get("more_results").is_none() && json["job"].get("more_materials").is_none());
    assert!(json["plies"][0]["variants"][0].get("material").is_none());
    let back = Project::load(&f).unwrap();
    assert!(back.freshness().unwrap().fresh);
}

#[test]
fn several_materials_survive_a_save_and_older_versions_refuse_the_file() {
    let mut p = two_materials();
    confirm_all(&mut p);
    p.set_results(vec![nested_on(&p, TWILL), nested_on(&p, UD)]);
    assert_eq!(p.result.as_ref().unwrap().layout.material.name, UD);
    let dir = tmp("two");
    let f = dir.join("p.plyroll");
    p.save(&f).unwrap();
    let text = std::fs::read_to_string(&f).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["version"], 2);
    let back = Project::load(&f).unwrap();
    assert_eq!(back.results().count(), 2);
    for r in back.results() {
        assert!(back.check_result(r).fresh, "{}", r.layout.material.name);
        assert!(r.plies.iter().all(|x| x.shape.source_file.is_absolute()));
    }
    assert!(back.layups_confirmed().is_ok());

    // A row on an unknown material would silently not be cut.
    std::fs::write(&f, text.replace("\"material\": \"Twill-200\"", "\"material\": \"Twill-201\"")).unwrap();
    let e = format!("{:#}", Project::load(&f).unwrap_err());
    assert!(e.contains("Twill-201") && e.contains("not a material"), "{e}");
}

#[test]
fn every_ply_is_nested_once_on_its_own_material() {
    let mut p = two_materials();
    let ud = p.nest_input(None).unwrap();
    let twill = p.nest_input_on(TWILL).unwrap();
    let total = |plies: &[PlyShape], id: u64, ids: &[u64]| -> u32 { plies.iter().zip(ids).filter(|(_, i)| **i == id).flat_map(|(x, _)| &x.variants).map(|x| x.qty).sum() };
    let rib = p.plies[0].id;
    // +45° on the narrow roll is split in two; on the twill roll it is whole.
    let pieces = ud.ply_ids.iter().filter(|&&i| i == rib).count();
    assert!(pieces > 1, "the narrow roll splits the rib");
    assert_eq!(total(&ud.plies, rib, &ud.ply_ids), 4 * pieces as u32);
    assert_eq!(total(&twill.plies, rib, &twill.ply_ids), 6);
    assert_eq!(twill.ply_ids.iter().filter(|&&i| i == rib).count(), 1);
    assert!(!ud.ply_ids.contains(&p.plies[1].id));
    assert!(ud.plies.iter().chain(&twill.plies).flat_map(|x| &x.variants).all(|x| x.material.is_none()));

    // The editor measures each row on its own roll.
    let fit = &project_view(&p)[0].fit;
    assert!(!fit[0].as_ref().unwrap().fits && fit[1].as_ref().unwrap().fits);

    // Two shapes with one name keep different names, also in different nests.
    let gusset = p.plies[1].id;
    p.rename(gusset, "rib").unwrap();
    let names = |x: &str| p.nest_input_on(x).unwrap().plies.iter().map(|x| x.shape.name.clone()).collect::<Vec<_>>();
    assert!(names(UD).iter().any(|n| n.starts_with("rib [")) && names(TWILL).contains(&"rib~2".to_string()), "{:?}", names(TWILL));
}

#[test]
fn a_change_only_outdates_the_nest_it_is_in() {
    let mut p = two_materials();
    let (ud, twill) = (nested_on(&p, UD), nested_on(&p, TWILL));
    let before = p.clone();
    let doubler = p.plies.iter().find(|x| x.variants.iter().all(|r| r.material.is_none()) && x.total_qty() > 0).unwrap().id;

    // Another quantity on UD.
    let mut rows = p.ply(doubler).unwrap().variants.clone();
    rows[0].qty += 1;
    p.set_variants(&[doubler], &rows).unwrap();
    assert!(!p.check_result(&ud).fresh && p.check_result(&twill).fresh);

    // A UD ply without a confirmed 0° does not hold up the twill.
    p = before.clone();
    p.set_mirrored(&[doubler], true).unwrap();
    assert!(p.nest_input_on(UD).is_err() && p.check_result(&twill).fresh);

    // Moving a ply to the other material outdates both.
    p = before.clone();
    p.set_ply_material(&[doubler], TWILL).unwrap();
    assert!(!p.check_result(&ud).fresh && !p.check_result(&twill).fresh);

    // New spacing on one.
    p = before.clone();
    p.replace_material(Some(TWILL), Material { spacing: 5.0, ..material(TWILL) }).unwrap();
    assert!(p.check_result(&ud).fresh && !p.check_result(&twill).fresh);

    // The old layout stays in view after choosing another material.
    p.replace_material(Some(TWILL), material("Twill-200-swap")).unwrap();
    assert_eq!(p.match_results(&[TWILL, UD]), [Some(1), Some(0)]);
    assert!(!p.check_result(&twill).fresh);
}

#[test]
fn a_ply_that_changes_material_keeps_its_place_in_the_layup() {
    let mut p = one_material();
    p.add_material(material(TWILL)).unwrap();
    let mut order = steps(&kit_a(&p));
    order.reverse();
    if let Step::Ply { note, .. } = &mut order[2] {
        *note = "corner first".into();
    }
    let Step::Ply { ply, angle_deg, .. } = order[2].clone() else { panic!() };
    p.set_layup(&Some("A".into()), order.clone(), "").unwrap();
    confirm_all(&mut p);
    let rows: Vec<Variant> = p
        .ply(ply)
        .unwrap()
        .variants
        .iter()
        .map(|x| if x.angle_deg == angle_deg { Variant { material: Some(TWILL.into()), ..x.clone() } } else { x.clone() })
        .collect();
    p.set_variants(&[ply], &rows).unwrap();
    let s = kit_a(&p);
    assert_eq!(s.status, LayupStatus::Check);
    assert!(s.changes.len() == 1 && s.changes[0].contains("is now cut from Twill-200"), "{:?}", s.changes);
    assert!(s.items.iter().all(|i| !i.added));
    match &s.items[2].step {
        Step::Ply { ply: q, material, note, .. } => assert_eq!((*q, material.as_deref(), note.as_str()), (ply, Some(TWILL), "corner first")),
        x => panic!("{x:?}"),
    }
    let shape = |s: &Step| if let Step::Ply { ply, angle_deg, .. } = s { (*ply, *angle_deg) } else { panic!() };
    assert_eq!(steps(&s).iter().map(shape).collect::<Vec<_>>(), order.iter().map(shape).collect::<Vec<_>>());
    p.confirm_layup(&Some("A".into()), true).unwrap();
    assert_eq!(kit_a(&p).status, LayupStatus::Ok);
}

#[test]
fn materials_are_added_replaced_and_removed_with_their_plies() {
    let mut p = two_materials();
    confirm_all(&mut p);
    p.job.more_materials[0].roll = Some("T-12".into());
    assert!(p.add_material(Material { name: "twill-200".into(), ..material(TWILL) }).is_err(), "same name");
    assert!(p.replace_material(None, material(TWILL)).is_err(), "already the second material");
    assert!(p.set_variants(&[p.plies[0].id], &[v(0.0, 1, "A", Some("Glass"))]).is_err());
    let e = p.remove_material(TWILL).unwrap_err().to_string();
    assert!(e.contains("rib") && e.contains("gusset"), "{e}");

    // Another material in its place takes the plies and the layup along.
    let qty = |p: &Project, k: Option<&str>| p.plies.iter().flat_map(|x| &x.variants).filter(|x| x.material.as_deref() == k).map(|x| x.qty).sum::<u32>();
    let on_twill = qty(&p, Some(TWILL));
    p.replace_material(Some(TWILL), material("Twill-200-swap")).unwrap();
    assert_eq!((qty(&p, Some(TWILL)), qty(&p, Some("Twill-200-swap"))), (0, on_twill));
    assert!(p.job.more_materials[0].roll.is_none(), "the roll was of the other material");
    assert!(p.layups_confirmed().is_ok());

    // With nothing left on UD it can go, and twill becomes the first material.
    let ids: Vec<u64> = p.plies.iter().map(|x| x.id).collect();
    p.set_ply_material(&ids, "Twill-200-swap").unwrap();
    assert_eq!(p.cut_keys(), [Some("Twill-200-swap".to_string())]);
    p.remove_material(UD).unwrap();
    assert_eq!(p.job.material.as_ref().unwrap().name, "Twill-200-swap");
    assert!(!p.multi() && qty(&p, None) > 0 && step_materials(&p).iter().all(Option::is_none));
    // The order was confirmed with UD plies in it, so it must be looked at again.
    assert_eq!(kit_a(&p).status, LayupStatus::Check);
    assert!(p.remove_material("Twill-200-swap").is_err());
}

#[test]
fn the_plybook_takes_every_ply_from_the_right_nest() {
    let mut p = two_materials();
    for s in p.layup_states() {
        let mut order = steps(&s);
        order.reverse();
        p.set_layup(&s.kit, order, "").unwrap();
    }
    confirm_all(&mut p);
    let nests = [nested_on(&p, UD), nested_on(&p, TWILL)];
    let book = p.plybook(&[(&nests[0]).into(), (&nests[1]).into()]).unwrap();
    let orders: Vec<Vec<usize>> = nests.iter().map(|r| cut_order(&r.plies, &r.layout)).collect();
    let mut seen = BTreeSet::new();
    for (k, s) in book.kits.iter().zip(p.layup_states()) {
        assert_eq!(k.steps.len(), s.items.len());
        for (b, i) in k.steps.iter().zip(&s.items) {
            let (BookStep::Ply(b), Step::Ply { ply, angle_deg, material, .. }) = (b, &i.step) else { panic!() };
            let r = &nests[b.nest];
            assert_eq!(r.layout.material.name, p.material_name(material));
            for piece in &b.pieces {
                assert_eq!(piece.cuts.len(), 2);
                for &cut in &piece.cuts {
                    assert!(seen.insert((b.nest, cut)), "cut {cut} of nest {} used twice", b.nest);
                    let pl = &r.layout.placements[orders[b.nest][cut - 1]];
                    let row = &r.plies[pl.shape_idx].variants[pl.variant_idx];
                    assert_eq!((r.ply_ids[pl.shape_idx], row.angle_deg, &row.kit), (*ply, *angle_deg, &k.kit));
                }
            }
        }
    }
    assert_eq!(seen.len(), nests.iter().map(|r| r.layout.placements.len()).sum::<usize>());

    // One nest is not enough, and they must be the right ones.
    assert!(p.plybook(&[(&nests[0]).into()]).is_err());
    assert!(p.plybook(&[(&nests[1]).into(), (&nests[0]).into()]).is_err());
}

fn tree(dir: &Path) -> BTreeSet<String> {
    fn walk(d: &Path, base: &Path, out: &mut BTreeSet<String>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let f = e.path();
            if f.is_dir() { walk(&f, base, out) } else { out.insert(f.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/")); }
        }
    }
    let mut out = BTreeSet::new();
    walk(dir, dir, &mut out);
    out
}

#[test]
fn an_export_never_mixes_old_and_new_files() {
    let mut p = two_materials();
    confirm_all(&mut p);
    let nests = [nested_on(&p, UD), nested_on(&p, TWILL)];
    let book = p.plybook(&nests.iter().map(BookNest::from).collect::<Vec<_>>()).unwrap();
    let dir = tmp("export");
    let out = |list: &[&NestResult], plybook: bool| {
        let jobs: Vec<JobNest> = list
            .iter()
            .map(|r| JobNest { plies: &r.plies, layout: &r.layout, summary: &r.summary, run: &r.run, warnings: &[], meta: ReportMeta { job: "demo".into(), date: "2026-12-24 10:00 UTC".into(), roll: None } })
            .collect();
        let written = write_job(&dir, &jobs, &OutputOptions { plybook: plybook.then(|| book.clone()), ..Default::default() }).unwrap();
        let t = tree(&dir);
        let w: BTreeSet<String> = written.iter().map(|f| f.strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/")).collect();
        (t, w)
    };
    let mine = |t: BTreeSet<String>| t.into_iter().filter(|f| !f.ends_with("notes.txt")).collect::<BTreeSet<_>>();
    let flat = ["report.json", "layout.svg", "layout.dxf", "plies.csv", "report.pdf", "labels.csv"];

    let (t, w) = out(&[&nests[0], &nests[1]], true);
    assert_eq!(t, w);
    assert!(t.contains("plybook.pdf") && t.contains(INDEX) && t.len() == 2 + 2 * flat.len(), "{t:?}");
    assert!(flat.iter().all(|f| t.contains(&format!("{TWILL}/{f}"))));
    std::fs::write(dir.join(TWILL).join("notes.txt"), "mine").unwrap();

    // One material: back to a flat folder, but the user's own file stays.
    let (t, w) = out(&[&nests[0]], false);
    assert!(t.contains("Twill-200/notes.txt"));
    assert_eq!(mine(t), w);
    assert_eq!(w, flat.iter().map(|f| f.to_string()).collect());

    // Several again: nothing flat is left.
    let (t, w) = out(&[&nests[0], &nests[1]], true);
    assert_eq!(mine(t), w);

    // One failed nest: no cut files for any material, and no plybook.
    let mut bad = nests[1].clone();
    bad.summary.verification.ok = false;
    let (t, w) = out(&[&nests[0], &bad], true);
    assert_eq!(mine(t), w);
    assert!(w.iter().all(|f| f == INDEX || f.ends_with("report.json") || f.ends_with("layout.svg")), "{w:?}");

    // A list that points elsewhere is not followed.
    let other = tmp("export-other");
    std::fs::write(other.join("layout.dxf"), "x").unwrap();
    let text = std::fs::read_to_string(dir.join(INDEX)).unwrap();
    let away = format!("../{}", other.file_name().unwrap().to_string_lossy());
    std::fs::write(dir.join(INDEX), text.replace("\nTwill-200,", &format!("\n{away},"))).unwrap();
    out(&[&nests[0]], false);
    assert!(other.join("layout.dxf").exists());
}
