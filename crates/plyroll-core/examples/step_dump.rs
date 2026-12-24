fn main() {
    for a in std::env::args().skip(1) {
        let t = std::time::Instant::now();
        let m = match plyroll_core::step::Model::load(std::path::Path::new(&a)) { Ok(m) => m, Err(e) => { println!("{a}: {e:#}"); continue } };
        let t1 = t.elapsed();
        let v = m.view();
        println!("{a}: {} faces, {} bodies, {:?}, load {:?}, view {:?}, {} tri, warnings {:?}", v.faces.len(), v.bodies.len(), v.unit, t1, t.elapsed() - t1, v.index.len() / 3, v.warnings);
        if v.faces.len() > 40 { 
            let mut why = std::collections::BTreeMap::new();
            for f in &v.faces { *why.entry(f.reason.clone().unwrap_or(f.kind.into())).or_insert(0) += 1; }
            println!("  {why:?}");
            continue }
        for (i, f) in v.faces.iter().enumerate() {
            let p = |i: u32| std::array::from_fn::<f64, 3, _>(|k| v.positions[i as usize * 3 + k] as f64);
            let ar: f64 = v.index[f.start..f.start + f.count].chunks(3).map(|t| { let (a, b, c) = (p(t[0]), p(t[1]), p(t[2])); let u: [f64; 3] = std::array::from_fn(|k| b[k] - a[k]); let w: [f64; 3] = std::array::from_fn(|k| c[k] - a[k]); let n = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]]; n.iter().map(|x| x * x).sum::<f64>().sqrt() / 2.0 }).sum();
            println!("  {i}: {} area {:?} drawn {ar:.1} edges {:.4?} smooth {:?} up {:.2?} {:?}", f.kind, f.area, m.edge_lengths(i), f.smooth, m.face_info(i).1, f.reason.as_deref().map(|r| &r[..r.len().min(40)]));
        }
    }
}
