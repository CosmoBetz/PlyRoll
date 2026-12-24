//! Boundary loops in surface coordinates: follows each loop round the surface
//! and cuts surfaces that meet themselves (tubes, full cones).

use super::nurbs::V3;
use crate::geom::{Pt, point_in_polygon, signed_area};

/// One edge of a loop, in the direction the loop runs.
#[derive(Clone, Debug)]
pub struct Img {
    /// Index of the model edge; None for a cut that is not an edge of the model.
    pub edge: Option<usize>,
    pub fwd: bool,
    pub q: Vec<Pt>,
}

pub type Loop = Vec<Img>;

pub fn points(l: &[Img]) -> Vec<Pt> {
    l.iter().flat_map(|i| i.q[..i.q.len() - 1].iter().copied()).collect()
}

fn shift(l: &mut [Img], d: Pt) {
    for q in l.iter_mut().flat_map(|i| &mut i.q) {
        *q = q.add(d);
    }
}

pub fn reverse(l: &mut Loop) {
    l.reverse();
    for i in l.iter_mut() {
        i.q.reverse();
        i.fwd = !i.fwd;
    }
}

fn cut(a: Pt, b: Pt) -> Img {
    Img { edge: None, fwd: true, q: vec![a, b] }
}

/// One coordinate along or across the direction that repeats.
fn co(p: Pt, axis: usize) -> f64 {
    if axis == 0 { p.x } else { p.y }
}

/// Starts a loop that runs once round at coordinate `x` of the repeating axis.
fn start_at(l: &Loop, axis: usize, x: f64, turn: Pt) -> Option<Loop> {
    let p = co(turn, axis);
    for (i, img) in l.iter().enumerate() {
        for k in 1..img.q.len() {
            let (a, b) = (img.q[k - 1], img.q[k]);
            let (ca, cb) = (co(a, axis), co(b, axis));
            if ca == cb {
                continue;
            }
            // Which turn of x lies on this step.
            let t = x + ((((ca + cb) / 2.0) - x) / p).round() * p;
            let f = (t - ca) / (cb - ca);
            if !(0.0..1.0).contains(&f) {
                continue;
            }
            let at = a.add(b.sub(a).scale(f));
            let mut tail = Img { q: vec![at], ..img.clone() };
            tail.q.extend_from_slice(&img.q[k..]);
            let mut head = Img { q: img.q[..k].to_vec(), ..img.clone() };
            head.q.push(at);
            let mut out: Loop = std::iter::once(tail).chain(l[i + 1..].iter().cloned()).collect();
            let mut rest: Loop = l[..i].iter().cloned().chain(std::iter::once(head)).collect();
            shift(&mut rest, turn);
            out.extend(rest);
            for i in &mut out {
                i.q.dedup_by(|a, b| a.dist(*b) < 1e-9);
            }
            out.retain(|i| i.q.len() > 1);
            return Some(out);
        }
    }
    None
}

/// Loops of (edge, direction, points) mapped with `param`, the outer one first.
/// `period` is the length after which each coordinate repeats.
pub fn build(raw: &[Vec<(usize, bool, Vec<V3>)>], param: &dyn Fn(V3, Option<Pt>) -> Pt, period: [Option<f64>; 2], apex: Option<V3>) -> Result<Vec<Loop>, String> {
    let mut closed: Vec<Loop> = Vec::new();
    let mut open: Vec<(Loop, usize, Pt)> = Vec::new();
    let near = |v: f64, p: Option<f64>| p.is_some_and(|p| (v.abs() - p).abs() < 1e-3 * p);
    for l in raw {
        let mut prev = None;
        let mut out: Loop = Vec::new();
        let mut at_apex = None;
        for (e, fwd, pts) in l {
            let q: Vec<Pt> = pts
                .iter()
                .map(|&p| {
                    let v = param(p, prev);
                    prev = Some(v);
                    v
                })
                .collect();
            out.push(Img { edge: Some(*e), fwd: *fwd, q });
            if apex.is_some_and(|a| pts.last().is_some_and(|&p| super::nurbs::dist(a, p) < 1e-6)) {
                at_apex = Some(out.len());
            }
        }
        let (Some(first), Some(last)) = (out.first().map(|i| i.q[0]), prev) else { continue };
        let d = last.sub(first);
        let small = |v: f64, p: Option<f64>| v.abs() < 0.05f64.min(p.unwrap_or(f64::MAX) * 1e-3);
        if small(d.x, period[0]) && small(d.y, period[1]) {
            closed.push(out);
        } else if let Some(k) = at_apex.filter(|&k| k < out.len() && near(d.x, period[0])) {
            // Came back from the apex one turn off: the seam of a full cone.
            shift(&mut out[k..], Pt::new(-d.x, 0.0));
            closed.push(out);
        } else if near(d.x, period[0]) && small(d.y, period[1]) {
            open.push((out, 0, Pt::new(d.x, 0.0)));
        } else if near(d.y, period[1]) && small(d.x, period[0]) {
            open.push((out, 1, Pt::new(0.0, d.y)));
        } else {
            return Err("its boundary does not close".into());
        }
    }
    let holes = closed.clone();
    let mut tries: Vec<Vec<Loop>> = Vec::new();
    match open.len() {
        0 => tries.push(closed),
        // A tube without a seam: cut it along the surface, away from holes if there are any.
        1 | 2 => {
            let (a, axis, turn) = open.remove(0);
            let b = match open.pop() {
                Some((mut b, bx, bt)) if bx == axis => {
                    if co(bt, axis) * co(turn, axis) > 0.0 {
                        reverse(&mut b);
                    }
                    Some(b)
                }
                None if apex.is_some() => None,
                _ => return Err("it closes on itself and has no clear place to cut".into()),
            };
            for k in 0..12 {
                let x = co(a[0].q[0], axis) + co(turn, axis) * k as f64 / 12.0;
                let Some(mut o) = start_at(&a, axis, x, turn) else { continue };
                let (s, e) = (o[0].q[0], o[o.len() - 1].q[o[o.len() - 1].q.len() - 1]);
                if let Some(b) = &b {
                    let back = Pt::new(-turn.x, -turn.y);
                    let Some(mut b) = start_at(b, axis, co(e, axis), back) else { continue };
                    let bs = b[0].q[0];
                    let mut d = Pt::new(0.0, 0.0);
                    if axis == 0 { d.x = e.x - bs.x } else { d.y = e.y - bs.y }
                    shift(&mut b, d);
                    let (bs, be) = (b[0].q[0], b[b.len() - 1].q[b[b.len() - 1].q.len() - 1]);
                    o.push(cut(e, bs));
                    o.extend(b);
                    o.push(cut(be, s));
                } else {
                    o.push(cut(e, Pt::new(e.x, 0.0)));
                    o.push(cut(Pt::new(s.x, 0.0), s));
                }
                let mut set = vec![o];
                set.extend(holes.iter().cloned());
                tries.push(set);
            }
        }
        _ => return Err("it closes on itself and has no clear place to cut".into()),
    }
    // Holes may come out one turn away from the outline.
    for mut set in tries {
        let Some(k) = (0..set.len()).max_by(|&i, &j| signed_area(&points(&set[i])).abs().total_cmp(&signed_area(&points(&set[j])).abs())) else { continue };
        set.swap(0, k);
        let outer = points(&set[0]);
        let ok = set[1..].iter_mut().all(|h| {
            let turns = |p: Option<f64>| p.map_or(vec![0.0], |p| vec![0.0, p, -p, 2.0 * p, -2.0 * p]);
            for dx in turns(period[0]) {
                for dy in turns(period[1]) {
                    let d = Pt::new(dx, dy);
                    if points(h).iter().all(|q| point_in_polygon(q.add(d), &outer)) {
                        shift(h, d);
                        return true;
                    }
                }
            }
            // Touching the outline is no reason to give up on a surface that does not repeat.
            period == [None, None]
        });
        if ok {
            return Ok(set);
        }
    }
    Err("a hole lies across the line where it would be cut open".into())
}
