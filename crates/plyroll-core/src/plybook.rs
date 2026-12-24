//! plybook.pdf: the layup instructions. Per kit, a layup sheet for every set
//! (tick boxes, cut numbers, notes), then a drawing of each ply in layup order.
//!
//! Plies are drawn as they are cut, seen from the face that is up on the
//! cutter, and turned so 0° runs left to right. So every drawing of a part
//! reads the same way and +45° always rises to the right. The flat drawings
//! hold no position on the tool, so none is shown.
//!
//! Cut numbers start again in the nest of every material. When a job has
//! several, the material is printed with every cut number.

use crate::export::{angle_color, inside_point};
use crate::geom::{Affine, BBox, FlattenMode, Path, Pt};
use crate::layup::{BookKit, BookPly, BookStep, Plybook};
use crate::model::{Layout, Material, MaterialKind, PlyShape};
use crate::pdf::{BODY_W, BOLD, BOTTOM, Doc, INK, KIT, MARGIN, MONO, MUTED, PAGE_H, PAGE_W, REG, RULE, est_width, fill_rect, fit, fmt_angle, hex, light, num, stroke_rect, text};
use crate::report::{ReportMeta, RunInfo};
use pdf_writer::Content;
use std::collections::HashMap;

pub const FILE: &str = "plybook.pdf";

const WORK_BG: (f32, f32, f32) = (1.0, 0.95, 0.82);
const WORK_INK: (f32, f32, f32) = (0.5, 0.3, 0.0);

/// One material's nest, as printed.
#[derive(Clone, Copy)]
pub struct PrintNest<'a> {
    pub plies: &'a [PlyShape],
    pub layout: &'a Layout,
    pub run: &'a RunInfo,
    pub meta: &'a ReportMeta,
}

/// Builds the whole plybook from the nests `Project::plybook` was given, in
/// the same order.
pub fn plybook_pdf(book: &Plybook, nests: &[PrintNest]) -> Vec<u8> {
    let positions: Vec<HashMap<usize, f64>> = nests.iter().map(|n| positions(n.plies, n.layout)).collect();
    let meta = nests[0].meta;
    let mut doc = Doc::default();
    for kit in &book.kits {
        for set in 0..book.sets as usize {
            Sheet { book, kit, set, nests, meta, positions: &positions }.draw(&mut doc);
        }
        cards(&mut doc, book, kit, nests, meta);
    }
    let left = if let [n] = nests {
        format!("PlyRoll plybook  ·  {}  ·  {}  ·  {}  ·  seed {}  ·  belongs to the report.pdf with the same date and seed", meta.job, n.layout.material.name, meta.date, n.run.seed)
    } else {
        let seeds: Vec<String> = nests.iter().map(|n| format!("{} seed {}", n.layout.material.name, n.run.seed)).collect();
        format!("PlyRoll plybook  ·  {}  ·  {}  ·  {}", meta.job, meta.date, seeds.join("  ·  "))
    };
    doc.each_page(|i, n, c, _, _| {
        text(c, REG, 7.0, MARGIN, MARGIN, MUTED, &fit(&left, BODY_W - 80.0, 7.0));
        let right = format!("page {} of {n}", i + 1);
        text(c, REG, 7.0, PAGE_W - MARGIN - est_width(&right, 7.0), MARGIN, MUTED, &right);
    });
    doc.finish(&format!("Plybook: {}", meta.job), false)
}

/// Distance from the roll start by cut number, metres.
fn positions(plies: &[PlyShape], layout: &Layout) -> HashMap<usize, f64> {
    crate::report::cut_plies(plies, layout).into_iter().map(|c| (c.cut_no, c.x_mm / 1000.0)).collect()
}

fn kit_title(kit: &BookKit) -> String {
    kit.kit.as_ref().map_or_else(|| "Plies without a kit".into(), |k| format!("Kit {k}"))
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Typed text with the symbols the PDF fonts lack spelled out, so that
/// "≥ 0.9 bar" and "≤ 0.9 bar" do not both print as "? 0.9 bar".
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '≥' | '⩾' => out.push_str(">="),
            '≤' | '⩽' => out.push_str("<="),
            '≠' => out.push_str("!="),
            '≈' | '∼' => out.push('~'),
            '→' | '⇒' => out.push_str("->"),
            '←' | '⇐' => out.push_str("<-"),
            '↑' => out.push_str("up"),
            '↓' => out.push_str("down"),
            '⌀' | '∅' => out.push('Ø'),
            'μ' => out.push('µ'),
            '″' => out.push('"'),
            '′' => out.push('\''),
            '\u{2009}' | '\u{202f}' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Words wrapped to `max_w`, at most `max_lines` (the last one cut short).
fn wrap(s: &str, max_w: f32, size: f32, max_lines: usize) -> Vec<String> {
    let s = plain(s);
    let per_line = (max_w / (0.6 * size)).floor().max(1.0) as usize;
    let mut lines: Vec<String> = Vec::new();
    for para in s.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > per_line {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
            // A word longer than the line is broken.
            while line.chars().count() > per_line {
                let rest = line.chars().skip(per_line).collect();
                lines.push(line.chars().take(per_line).collect());
                line = rest;
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            *last = last.chars().take(per_line - 1).chain(['…']).collect();
        }
    }
    lines
}

// ---------------------------------------------------------------- layup sheet

const COL_NO: f32 = MARGIN + 20.0;
const COL_PLY: f32 = MARGIN + 52.0;
const COL_ANGLE: f32 = MARGIN + 245.0;
const COL_CUT: f32 = MARGIN + 310.0;
const COL_NOTE: f32 = MARGIN + 455.0;
/// Columns when the job has several materials.
const MULTI: Cols = Cols { angle: MARGIN + 190.0, material: Some(MARGIN + 250.0), cut: MARGIN + 385.0, note: MARGIN + 525.0 };
const SINGLE: Cols = Cols { angle: COL_ANGLE, material: None, cut: COL_CUT, note: COL_NOTE };
const LINE: f32 = 11.0;
const SIGN_OFF: f32 = 24.0;

#[derive(Clone, Copy)]
struct Cols {
    angle: f32,
    material: Option<f32>,
    cut: f32,
    note: f32,
}

impl Cols {
    /// The full name, on as many lines as it takes: a name cut short could be
    /// that of another material.
    fn material_lines(&self, name: &str) -> Vec<String> {
        self.material.map_or_else(Vec::new, |x| wrap(name, self.cut - x - 8.0, 8.5, usize::MAX))
    }

    fn note_lines(&self, note: &str) -> Vec<String> {
        wrap(note, PAGE_W - MARGIN - self.note, 8.5, usize::MAX)
    }
}

struct Sheet<'a> {
    book: &'a Plybook,
    kit: &'a BookKit,
    set: usize,
    nests: &'a [PrintNest<'a>],
    meta: &'a ReportMeta,
    /// Per nest.
    positions: &'a [HashMap<usize, f64>],
}

impl Sheet<'_> {
    fn cols(&self) -> Cols {
        if self.nests.len() > 1 { MULTI } else { SINGLE }
    }

    fn material(&self, p: &BookPly) -> &str {
        &self.nests[p.nest].layout.material.name
    }

    fn draw(&self, doc: &mut Doc) {
        // Every line of the notes is printed, on more pages if it takes them.
        let notes = wrap(&self.kit.notes, BODY_W - 12.0, 9.0, usize::MAX);
        let (mut y, mut done) = self.page(doc, false, &notes);
        while done < notes.len() {
            let (next, n) = self.page(doc, true, &notes[done..]);
            y = next;
            done += n;
        }
        let cols = self.cols();
        let count = self.kit.steps.len();
        for (i, step) in self.kit.steps.iter().enumerate() {
            let h = self.rows(step) as f32 * LINE + 6.0;
            // The last step keeps the sign-off line company.
            let need = if i + 1 == count { h + SIGN_OFF } else { h };
            if y - need < BOTTOM {
                y = self.page(doc, true, &[]).0;
            }
            let c = doc.page();
            let base = y;
            y -= h;
            match step {
                BookStep::Work(t) => {
                    fill_rect(c, MARGIN, y + 11.0, BODY_W, h, WORK_BG);
                    tick(c, MARGIN + 4.0, base);
                    for (i, l) in wrap(t, PAGE_W - MARGIN - COL_PLY - 6.0, 9.0, usize::MAX).iter().enumerate() {
                        text(c, BOLD, 9.0, COL_PLY, base - i as f32 * LINE, WORK_INK, l);
                    }
                }
                BookStep::Ply(p) => {
                    tick(c, MARGIN + 4.0, base);
                    text(c, BOLD, 10.0, COL_NO, base, INK, &p.no.to_string());
                    text(c, REG, 9.0, COL_PLY, base, INK, &fit(&p.name, cols.angle - COL_PLY - 8.0, 9.0));
                    if let Some(x) = cols.material {
                        for (i, l) in cols.material_lines(self.material(p)).iter().enumerate() {
                            text(c, BOLD, 8.5, x, base - i as f32 * LINE, INK, l);
                        }
                    }
                    swatch(c, cols.angle, base, p.angle_deg);
                    text(c, BOLD, 9.0, cols.angle + 13.0, base, INK, &fmt_angle(p.angle_deg));
                    let n = p.pieces.len();
                    for (i, piece) in p.pieces.iter().enumerate() {
                        let no = piece.cuts[self.set];
                        let at = self.positions[p.nest].get(&no).copied().unwrap_or(0.0);
                        let part = if n > 1 { format!("  [{}/{n}]", i + 1) } else { String::new() };
                        text(c, MONO, 8.5, cols.cut, base - i as f32 * LINE, INK, &format!("{no:>3} @ {at:>5.2} m{part}"));
                    }
                    for (i, l) in cols.note_lines(&p.note).iter().enumerate() {
                        text(c, REG, 8.5, cols.note, base - i as f32 * LINE, INK, l);
                    }
                }
            }
            rule(c, y + 11.0);
        }
        // Sign-off.
        let c = doc.page();
        y -= SIGN_OFF - 6.0;
        for (i, label) in ["Laid up by", "Date", "Checked by", "Date"].iter().enumerate() {
            let x = MARGIN + [0.0, 240.0, 385.0, 625.0][i];
            let w = [225.0, 130.0, 225.0, BODY_W - 625.0][i];
            text(c, REG, 8.5, x, y, MUTED, label);
            c.set_stroke_rgb(0.4, 0.4, 0.4);
            c.set_line_width(0.6);
            c.move_to(x + est_width(label, 8.5) + 4.0, y - 2.0);
            c.line_to(x + w, y - 2.0);
            c.stroke();
        }
    }

    fn rows(&self, step: &BookStep) -> usize {
        match step {
            BookStep::Work(t) => wrap(t, PAGE_W - MARGIN - COL_PLY - 6.0, 9.0, usize::MAX).len(),
            BookStep::Ply(p) => p.pieces.len().max(self.cols().note_lines(&p.note).len()).max(self.cols().material_lines(self.material(p)).len()),
        }
        .max(1)
    }

    /// Starts a page with as many of the `notes` lines as fit; returns the
    /// first row's baseline and how many lines it printed. While lines are
    /// left over the page has no rows.
    fn page(&self, doc: &mut Doc, cont: bool, notes: &[String]) -> (f32, usize) {
        let c = doc.new_page();
        let mut y = PAGE_H - MARGIN - 14.0;
        let set = if self.book.sets > 1 { format!("  ·  set {} of {}", self.set + 1, self.book.sets) } else { String::new() };
        let title = format!("Layup sheet{}: {}  ·  {}{set}", if cont { " (continued)" } else { "" }, self.meta.job, kit_title(self.kit));
        text(c, BOLD, 14.0, MARGIN, y, INK, &fit(&title, BODY_W, 14.0));
        y -= 15.0;
        if !cont {
            // The kit's materials, each with its roll.
            let used: Vec<(String, usize)> = self
                .nests
                .iter()
                .enumerate()
                .map(|(i, n)| {
                    let mut s = n.layout.material.name.clone();
                    if let Some(r) = &n.meta.roll {
                        s.push_str(&format!("  ·  roll {}", r.id));
                        if !r.batch.is_empty() {
                            s.push_str(&format!("  ·  batch {}", r.batch));
                        }
                    }
                    (s, self.kit.steps.iter().filter(|s| matches!(s, BookStep::Ply(p) if p.nest == i)).count())
                })
                .filter(|(_, n)| *n > 0)
                .collect();
            let plies = plural(self.kit.plies(), "ply", "plies");
            if self.nests.len() == 1 {
                let on = used.first().map_or("", |u| u.0.as_str());
                text(c, REG, 9.5, MARGIN, y, INK, &fit(&format!("{plies}  ·  {on}  ·  {}", self.meta.date), BODY_W, 9.5));
                y -= 12.0;
                text(c, REG, 8.5, MARGIN, y, MUTED, "Ply 1 goes on the tool first. Match the cut number before laying each ply, and tick it once it is down. @ is the distance from the roll start.");
            } else {
                text(c, REG, 9.5, MARGIN, y, INK, &fit(&format!("{plies}  ·  {}", self.meta.date), BODY_W, 9.5));
                for (s, n) in &used {
                    y -= 12.0;
                    text(c, REG, 9.0, MARGIN + 8.0, y, INK, &fit(&format!("{}  ·  {s}", plural(*n, "ply", "plies")), BODY_W - 8.0, 9.0));
                }
                y -= 12.0;
                text(c, REG, 8.5, MARGIN, y, MUTED, "Ply 1 goes on the tool first. Match the material and the cut number: every material has its own numbers. Tick each ply once it is down.");
            }
            y -= 8.0;
        }
        let mut n = 0;
        if !notes.is_empty() {
            n = notes.len().min(((y - BOTTOM - 6.0) / LINE) as usize);
            // No room under them for the headings and a few rows: they go on.
            if n == notes.len() && y - n as f32 * LINE - 80.0 < BOTTOM {
                n = n.saturating_sub(6).max(1);
            }
            let h = n as f32 * LINE + 6.0;
            fill_rect(c, MARGIN, y - h, BODY_W, h, (0.94, 0.95, 0.98));
            for (i, l) in notes[..n].iter().enumerate() {
                text(c, REG, 9.0, MARGIN + 6.0, y - 11.0 - i as f32 * LINE, INK, l);
            }
            y -= h + 2.0;
            if n < notes.len() {
                return (y, n);
            }
        }
        y -= 12.0;
        let cols = self.cols();
        for (x, h) in [(COL_NO, "No."), (COL_PLY, "Ply"), (cols.angle, "Angle"), (cols.cut, "Cut no. @ position"), (cols.note, "Note")] {
            text(c, BOLD, 8.0, x, y, MUTED, h);
        }
        if let Some(x) = cols.material {
            text(c, BOLD, 8.0, x, y, MUTED, "Material");
        }
        c.set_stroke_rgb(0.5, 0.5, 0.5);
        c.set_line_width(0.5);
        c.move_to(MARGIN, y - 4.0);
        c.line_to(PAGE_W - MARGIN, y - 4.0);
        c.stroke();
        (y - 16.0, n)
    }
}

fn tick(c: &mut Content, x: f32, base: f32) {
    stroke_rect(c, x, base - 1.5, 9.0, 9.0, (0.25, 0.25, 0.25), 0.7);
}

fn swatch(c: &mut Content, x: f32, base: f32, angle: f64) {
    fill_rect(c, x, base - 1.0, 9.0, 8.0, light(hex(angle_color(angle))));
    stroke_rect(c, x, base - 1.0, 9.0, 8.0, (0.3, 0.3, 0.3), 0.4);
}

fn rule(c: &mut Content, y: f32) {
    c.set_stroke_rgb(RULE.0, RULE.1, RULE.2);
    c.set_line_width(0.3);
    c.move_to(MARGIN, y);
    c.line_to(PAGE_W - MARGIN, y);
    c.stroke();
}

// ---------------------------------------------------------------- ply drawings

const COLS: usize = 3;
const ROWS: usize = 2;
const GAP: f32 = 12.0;
const HEAD: f32 = 44.0;

/// What the thin lines on the drawings of a material show.
fn direction(m: &Material) -> &'static str {
    match m.kind {
        MaterialKind::Ud => "fibre",
        MaterialKind::Twill if m.warp_weft_interchangeable => "warp or weft",
        MaterialKind::Twill => "warp",
    }
}

fn cards(doc: &mut Doc, book: &Plybook, kit: &BookKit, nests: &[PrintNest], meta: &ReportMeta) {
    // Work steps go on the card of the ply that follows; those after the last ply on its card.
    let mut list: Vec<(&BookPly, Vec<&str>, Vec<&str>)> = Vec::new();
    let mut before = Vec::new();
    for s in &kit.steps {
        match s {
            BookStep::Work(t) => before.push(t.as_str()),
            BookStep::Ply(p) => list.push((p, std::mem::take(&mut before), Vec::new())),
        }
    }
    if let Some(last) = list.last_mut() {
        last.2 = before;
    }
    let top = PAGE_H - MARGIN - HEAD;
    let w = (BODY_W - GAP * (COLS - 1) as f32) / COLS as f32;
    let h = (top - BOTTOM - GAP * (ROWS - 1) as f32) / ROWS as f32;
    for (i, (p, before, after)) in list.iter().enumerate() {
        let slot = i % (COLS * ROWS);
        if slot == 0 {
            let c = doc.new_page();
            let mut y = PAGE_H - MARGIN - 14.0;
            let title = format!("Plies in layup order: {}  ·  {}", meta.job, kit_title(kit));
            text(c, BOLD, 14.0, MARGIN, y, INK, &fit(&title, BODY_W, 14.0));
            y -= 13.0;
            // For the materials on this page, in layup order.
            let mut dirs: Vec<&str> = Vec::new();
            for (p, ..) in &list[i..(i + COLS * ROWS).min(list.len())] {
                let d = direction(&nests[p.nest].layout.material);
                if !dirs.contains(&d) {
                    dirs.push(d);
                }
            }
            let dir = match &dirs[..] {
                [d] => d.to_string(),
                _ => "fibre on UD and the warp on twill (or its weft, where they may be swapped)".to_string(),
            };
            text(c, REG, 8.0, MARGIN, y, MUTED, &format!("0° runs left to right on every drawing; the thin lines show the {dir}. Each ply is seen from the face that is up on the cutter."));
            text(c, REG, 8.0, MARGIN, y - 10.0, MUTED, "Drawings are not to one scale and do not show the position on the tool. Text ending in … is in full on the layup sheet.");
        }
        let x = MARGIN + (slot % COLS) as f32 * (w + GAP);
        let y = top - h - (slot / COLS) as f32 * (h + GAP);
        card(doc.page(), [x, y, w, h], p, before, after, book.sets, nests);
    }
}

fn card(c: &mut Content, [x, y, w, h]: [f32; 4], p: &BookPly, before: &[&str], after: &[&str], sets: u32, nests: &[PrintNest]) {
    const PAD: f32 = 7.0;
    let inner = w - 2.0 * PAD;
    let mut top = y + h;
    // Work before the ply, as a band across the top.
    if !before.is_empty() {
        let lines = wrap(&format!("First: {}", before.join("; ")), inner, 8.0, 3);
        let bh = lines.len() as f32 * 10.0 + 5.0;
        fill_rect(c, x, top - bh, w, bh, WORK_BG);
        for (i, l) in lines.iter().enumerate() {
            text(c, BOLD, 8.0, x + PAD, top - 10.0 - i as f32 * 10.0, WORK_INK, l);
        }
        top -= bh;
    }
    let no = p.no.to_string();
    text(c, BOLD, 20.0, x + PAD, top - 21.0, INK, &no);
    let nx = x + PAD + no.chars().count() as f32 * 11.2 + 8.0;
    let angle = fmt_angle(p.angle_deg);
    let aw = est_width(&angle, 14.0);
    text(c, BOLD, 10.0, nx, top - 13.0, INK, &fit(&p.name, x + w - PAD - aw - 8.0 - nx, 10.0));
    text(c, BOLD, 14.0, x + w - PAD - aw, top - 18.0, INK, &angle);
    let cuts = if sets > 1 {
        "cut no.: see the layup sheet".to_string()
    } else {
        let n = p.pieces.len();
        let nos: Vec<String> =
            p.pieces.iter().enumerate().map(|(i, q)| if n > 1 { format!("{} [{}/{n}]", q.cuts[0], i + 1) } else { q.cuts[0].to_string() }).collect();
        format!("cut no. {}", nos.join(", "))
    };
    text(c, REG, 8.0, nx, top - 23.0, MUTED, &fit(&cuts, x + w - PAD - aw - 8.0 - nx, 8.0));

    // The material on a line of its own when there are several.
    let mut head = 32.0;
    if nests.len() > 1 {
        for l in wrap(&nests[p.nest].layout.material.name, x + w - PAD - nx, 8.0, usize::MAX) {
            text(c, BOLD, 8.0, nx, top - head - 1.0, INK, &l);
            head += 10.0;
        }
    }

    // Notes and work after the ply, at the bottom.
    let mut foot = y + PAD;
    if !after.is_empty() {
        let lines = wrap(&format!("Then: {}", after.join("; ")), inner, 8.0, 3);
        let bh = lines.len() as f32 * 10.0 + 5.0;
        fill_rect(c, x, y, w, bh, WORK_BG);
        for (i, l) in lines.iter().enumerate() {
            text(c, BOLD, 8.0, x + PAD, y + bh - 10.0 - i as f32 * 10.0, WORK_INK, l);
        }
        foot = y + bh + 5.0;
    }
    let notes = wrap(&p.note, inner, 8.0, 4);
    for l in notes.iter().rev() {
        text(c, REG, 8.0, x + PAD, foot, INK, l);
        foot += 10.0;
    }
    // The 0° axis.
    let ax = x + w / 2.0;
    c.set_stroke_rgb(0.2, 0.2, 0.2);
    c.set_line_width(0.6);
    c.set_dash_pattern([4.0, 2.0], 0.0);
    c.move_to(ax - 48.0, foot + 3.0);
    c.line_to(ax - 10.0, foot + 3.0);
    c.move_to(ax + 10.0, foot + 3.0);
    c.line_to(ax + 48.0, foot + 3.0);
    c.stroke();
    c.set_dash_pattern(std::iter::empty::<f32>(), 0.0);
    text(c, BOLD, 7.5, ax - 5.0, foot, INK, "0°");
    drawing(c, [x + PAD, foot + 12.0, inner, top - head - foot - 12.0], p, sets, nests[p.nest].plies);
    stroke_rect(c, x, y, w, h, (0.6, 0.6, 0.6), 0.6);
}

/// The ply (all its pieces, where they belong in it), fitted into a box.
fn drawing(c: &mut Content, [x, y, w, h]: [f32; 4], p: &BookPly, sets: u32, plies: &[PlyShape]) {
    // Room for the size under the drawing.
    let (y, h) = (y + 10.0, h - 10.0);
    // 0° along x.
    let turn = Affine::rot_trans(-plies[p.pieces[0].shape_idx].ref_deg, 0.0, 0.0);
    let tf = |q: &Path| q.transformed(&turn, 0.01);
    let shapes: Vec<(Path, Vec<Path>)> = p
        .pieces
        .iter()
        .map(|q| {
            let s = &plies[q.shape_idx].shape;
            (tf(&s.outer), s.holes.iter().map(tf).collect())
        })
        .collect();
    let all: Vec<Pt> = shapes.iter().flat_map(|(o, _)| o.flatten(0.1, FlattenMode::Inscribed)).collect();
    let b = BBox::of(&all);
    let s = (w as f64 / b.width().max(1e-6)).min(h as f64 / b.height().max(1e-6));
    let (cx, cy) = ((b.min.x + b.max.x) / 2.0, (b.min.y + b.max.y) / 2.0);
    let (ox, oy) = (x as f64 + w as f64 / 2.0, y as f64 + h as f64 / 2.0);
    let at = |q: Pt| ((ox + (q.x - cx) * s) as f32, (oy + (q.y - cy) * s) as f32);
    let tol = (0.2 / s).clamp(0.01, 5.0);
    let color = hex(angle_color(p.angle_deg));
    let fill = light(light(color));
    let (sn, cs) = p.angle_deg.to_radians().sin_cos();
    for (outer, holes) in &shapes {
        let loops: Vec<Vec<Pt>> = std::iter::once(outer).chain(holes).map(|l| l.flatten(tol, FlattenMode::Inscribed)).collect();
        let trace = |c: &mut Content| {
            for l in &loops {
                for (i, q) in l.iter().enumerate() {
                    let (px, py) = at(*q);
                    if i == 0 {
                        c.move_to(px, py);
                    } else {
                        c.line_to(px, py);
                    }
                }
                c.close_path();
            }
        };
        c.save_state();
        c.set_fill_rgb(fill.0, fill.1, fill.2);
        trace(c);
        c.clip_even_odd();
        c.end_path();
        fill_rect(c, x, y, w, h, fill);
        // Fibre lines through the middle of the drawing, 5 pt apart.
        c.set_stroke_rgb(color.0, color.1, color.2);
        c.set_line_width(0.5);
        let reach = (w as f64).hypot(h as f64) / 2.0;
        let n = (reach / 5.0).ceil() as i32;
        for k in -n..=n {
            let off = k as f64 * 5.0;
            let (mx, my) = (ox - sn * off, oy + cs * off);
            c.move_to((mx - cs * reach) as f32, (my - sn * reach) as f32);
            c.line_to((mx + cs * reach) as f32, (my + sn * reach) as f32);
        }
        c.stroke();
        c.restore_state();
        c.set_stroke_rgb(INK.0, INK.1, INK.2);
        c.set_line_width(0.9);
        trace(c);
        c.stroke();
    }
    // Which piece is which.
    if p.pieces.len() > 1 {
        for (i, ((outer, holes), piece)) in shapes.iter().zip(&p.pieces).enumerate() {
            let (q, _) = inside_point(outer, holes);
            let (px, py) = at(q);
            let t = if sets > 1 { format!("{}/{}", i + 1, p.pieces.len()) } else { piece.cuts[0].to_string() };
            let tw = est_width(&t, 9.0) + 4.0;
            fill_rect(c, px - tw / 2.0, py - 5.0, tw, 11.0, (1.0, 1.0, 1.0));
            text(c, BOLD, 9.0, px - tw / 2.0 + 2.0, py - 3.0, KIT, &t);
        }
    }
    let size = format!("{} × {} mm", num(b.width().round()), num(b.height().round()));
    text(c, REG, 7.0, x + w / 2.0 - est_width(&size, 7.0) / 2.0, y - 9.0, MUTED, &size);
}

#[cfg(test)]
mod tests {
    use super::{plain, wrap};

    #[test]
    fn symbols_keep_their_meaning() {
        assert_eq!(plain("≥ 0.9 bar → hold, Ø 5 ±1°, 20 μm"), ">= 0.9 bar -> hold, Ø 5 ±1°, 20 µm");
        assert_ne!(plain("≥1"), plain("≤1"));
    }

    #[test]
    fn wrapping() {
        assert_eq!(wrap("", 100.0, 10.0, 5), Vec::<String>::new());
        assert_eq!(wrap("one two three", 60.0, 10.0, 5), ["one two", "three"]);
        assert_eq!(wrap("line one\nline two", 600.0, 10.0, 5), ["line one", "line two"]);
        assert_eq!(wrap("abcdefghijklmno", 60.0, 10.0, 5), ["abcdefghij", "klmno"]);
        let cut = wrap("one two three four five", 60.0, 10.0, 2);
        assert_eq!(cut.len(), 2);
        assert!(cut[1].ends_with('…') && cut[1].chars().count() <= 11, "{cut:?}");
    }
}
