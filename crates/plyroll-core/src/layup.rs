//! Layup order: which ply goes on the tool when, per kit, for one set.
//!
//! Quantities stay the source of truth. A saved order is compared with them
//! every time it is read: steps whose ply is gone are dropped, missing plies
//! are added at the end, and either one puts the order back to "check". So no
//! edit of the plies can leave a wrong order looking right, and undoing the
//! edit brings the confirmed order back.
//!
//! The order is not part of the nest: changing it never makes a nest out of
//! date. The plybook ties every step to the plies cut for it and is refused
//! unless each cut ply belongs to exactly one step.

use crate::export::{angle_text, cut_order};
use crate::model::{Layout, PlyShape};
use crate::project::Project;
use anyhow::{Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Longest note or instruction, characters.
pub const MAX_TEXT: usize = 500;

/// One line of a layup. Step 1 goes on the tool first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Step {
    /// One ply: a shape at an angle.
    Ply {
        /// Project ply id.
        ply: u64,
        angle_deg: f64,
        /// Where or how to lay it.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        note: String,
    },
    /// Work between plies that is not cut from the roll: a debulk, a core, film.
    Work { text: String },
}

impl Step {
    /// The step without its note, to tell a new order from a new note.
    fn bare(&self) -> Step {
        match self {
            Step::Ply { ply, angle_deg, .. } => Step::Ply { ply: *ply, angle_deg: *angle_deg, note: String::new() },
            s => s.clone(),
        }
    }
}

/// The saved order of one kit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layup {
    /// None = the plies without a kit.
    pub kit: Option<String>,
    pub steps: Vec<Step>,
    /// The user has checked the order.
    #[serde(default)]
    pub confirmed: bool,
    /// Notes for the whole layup, printed at the top of its sheet.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LayupStatus {
    /// No order saved yet; plies are listed in project order.
    Unset,
    /// Not confirmed, or the plies changed since it was.
    Check,
    Ok,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LayupItem {
    pub step: Step,
    /// Added at the end because the saved order does not have it.
    pub added: bool,
}

/// A kit's order as it stands against the current quantities.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LayupState {
    pub kit: Option<String>,
    pub status: LayupStatus,
    pub items: Vec<LayupItem>,
    /// Plies in one set.
    pub plies: usize,
    pub notes: String,
    /// What changed since the order was saved, for the user.
    pub changes: Vec<String>,
}

/// Plies of one kit, per set: (project ply id, angle, quantity).
type Demand = Vec<(u64, f64, u32)>;

fn same_angle(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

pub fn kit_name(kit: &Option<String>) -> String {
    kit.as_ref().map_or_else(|| "no kit".into(), |k| format!("kit {k}"))
}

/// The confirmed layup orders tied to the plies cut for them, ready to print.
#[derive(Clone, Debug, PartialEq)]
pub struct Plybook {
    pub sets: u32,
    pub kits: Vec<BookKit>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BookKit {
    pub kit: Option<String>,
    pub notes: String,
    pub steps: Vec<BookStep>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BookStep {
    Work(String),
    Ply(BookPly),
}

#[derive(Clone, Debug, PartialEq)]
pub struct BookPly {
    /// 1 = first ply on the tool. Work steps are not numbered, so adding one
    /// does not renumber the plies.
    pub no: usize,
    pub name: String,
    pub angle_deg: f64,
    pub note: String,
    /// One, or one per piece of a split ply.
    pub pieces: Vec<BookPiece>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BookPiece {
    /// Index into the nested plies.
    pub shape_idx: usize,
    /// Cut number for each set (the `order` column of plies.csv).
    pub cuts: Vec<usize>,
}

impl Project {
    /// Kits with something to cut, in first-seen order; `None` (no kit) last.
    /// The same order as `kits::kit_order` and the report.
    fn layup_kits(&self) -> Vec<Option<String>> {
        let mut kits: Vec<Option<String>> = Vec::new();
        for v in self.plies.iter().flat_map(|p| &p.variants).filter(|v| v.qty > 0) {
            if !kits.contains(&v.kit) {
                kits.push(v.kit.clone());
            }
        }
        kits.sort_by_key(|k| k.is_none());
        kits
    }

    fn demand(&self, kit: &Option<String>) -> Demand {
        let mut out: Demand = Vec::new();
        for p in &self.plies {
            for v in p.variants.iter().filter(|v| v.qty > 0 && v.kit == *kit) {
                match out.iter_mut().find(|(id, a, _)| *id == p.id && same_angle(*a, v.angle_deg)) {
                    Some(d) => d.2 += v.qty,
                    None => out.push((p.id, v.angle_deg, v.qty)),
                }
            }
        }
        out
    }

    fn step_label(&self, id: u64, angle: f64) -> String {
        let name = self.ply(id).map_or_else(|_| "a removed ply".to_string(), |p| p.shape.name.clone());
        format!("{name} {}°", angle_text(angle))
    }

    /// Every kit's layup order, checked against the current quantities.
    pub fn layup_states(&self) -> Vec<LayupState> {
        self.layup_kits().iter().map(|k| self.layup_state(k)).collect()
    }

    fn layup_state(&self, kit: &Option<String>) -> LayupState {
        let mut left = self.demand(kit);
        let plies = left.iter().map(|d| d.2 as usize).sum();
        let saved = self.layups.iter().find(|l| l.kit == *kit);
        let mut items = Vec::new();
        let mut dropped: Vec<(String, usize)> = Vec::new();
        let mut added: Vec<(String, usize)> = Vec::new();
        for step in saved.map_or(&[][..], |l| &l.steps) {
            if let Step::Ply { ply, angle_deg, .. } = step {
                match left.iter_mut().find(|(id, a, n)| id == ply && same_angle(*a, *angle_deg) && *n > 0) {
                    Some(d) => d.2 -= 1,
                    None => {
                        count(&mut dropped, self.step_label(*ply, *angle_deg));
                        continue;
                    }
                }
            }
            items.push(LayupItem { step: step.clone(), added: false });
        }
        for (ply, angle_deg, n) in left {
            for _ in 0..n {
                items.push(LayupItem { step: Step::Ply { ply, angle_deg, note: String::new() }, added: saved.is_some() });
                count(&mut added, self.step_label(ply, angle_deg));
            }
        }
        let mut changes = Vec::new();
        if saved.is_some() {
            changes.extend(added.iter().map(|(l, n)| format!("{l} ×{n} added at the end")));
            changes.extend(dropped.iter().map(|(l, n)| format!("{l} ×{n} removed")));
        }
        let status = match saved {
            None => LayupStatus::Unset,
            Some(l) if l.confirmed && changes.is_empty() => LayupStatus::Ok,
            Some(_) => LayupStatus::Check,
        };
        LayupState { kit: kit.clone(), status, items, plies, notes: saved.map_or_else(String::new, |l| l.notes.clone()), changes }
    }

    fn known_kit(&self, kit: &Option<String>) -> Result<()> {
        ensure!(self.layup_kits().contains(kit), "there are no plies to lay up in {}", kit_name(kit));
        Ok(())
    }

    /// Saves a kit's order. The steps must hold exactly the kit's plies. A new
    /// order has to be confirmed again; new notes alone do not undo that.
    pub fn set_layup(&mut self, kit: &Option<String>, steps: Vec<Step>, notes: &str) -> Result<()> {
        self.known_kit(kit)?;
        let mut left = self.demand(kit);
        let mut clean = Vec::with_capacity(steps.len());
        for s in steps {
            clean.push(match s {
                Step::Ply { ply, angle_deg, note } => {
                    let d = left
                        .iter_mut()
                        .find(|(id, a, n)| *id == ply && same_angle(*a, angle_deg) && *n > 0)
                        .ok_or_else(|| anyhow!("{} has more {} than its quantity", kit_name(kit), self.step_label(ply, angle_deg)))?;
                    d.2 -= 1;
                    Step::Ply { ply, angle_deg: d.1, note: text(&note)? }
                }
                Step::Work { text: t } => {
                    let t = text(&t)?;
                    ensure!(!t.is_empty(), "an instruction needs a text");
                    Step::Work { text: t }
                }
            });
        }
        if let Some((id, a, n)) = left.iter().find(|d| d.2 > 0) {
            bail!("{} is missing {} ×{n}", kit_name(kit), self.step_label(*id, *a));
        }
        let notes = notes.trim();
        ensure!(notes.chars().count() <= 4 * MAX_TEXT, "the layup notes are too long (at most {} characters)", 4 * MAX_TEXT);
        let old = self.layup_state(kit);
        let same = old.status == LayupStatus::Ok && old.items.iter().map(|i| i.step.bare()).eq(clean.iter().map(Step::bare));
        self.put_layup(Layup { kit: kit.clone(), steps: clean, confirmed: same, notes: notes.to_string() });
        Ok(())
    }

    /// Accepts a kit's order as it is listed now, or takes that back.
    pub fn confirm_layup(&mut self, kit: &Option<String>, on: bool) -> Result<()> {
        self.known_kit(kit)?;
        let s = self.layup_state(kit);
        self.put_layup(Layup { kit: kit.clone(), steps: s.items.into_iter().map(|i| i.step).collect(), confirmed: on, notes: s.notes });
        Ok(())
    }

    fn put_layup(&mut self, l: Layup) {
        match self.layups.iter_mut().find(|x| x.kit == l.kit) {
            Some(x) => *x = l,
            None => self.layups.push(l),
        }
    }

    /// An error naming the kits whose order is not confirmed.
    pub fn layups_confirmed(&self) -> Result<()> {
        let open: Vec<String> = self
            .layup_states()
            .iter()
            .filter(|s| s.status != LayupStatus::Ok)
            .map(|s| {
                let why = match s.status {
                    LayupStatus::Unset => "no order set".to_string(),
                    _ if !s.changes.is_empty() => s.changes.join(", "),
                    _ => "not confirmed".to_string(),
                };
                format!("{} ({why})", kit_name(&s.kit))
            })
            .collect();
        ensure!(open.is_empty(), "the plybook needs a confirmed layup order; check it in the Layup view, or leave the plybook out:\n  {}", open.join("\n  "));
        Ok(())
    }

    /// Ties the confirmed layup orders to the plies of a nest of this project.
    /// `plies` and `ply_ids` are the nested ones (`NestInput` / `NestResult`).
    pub fn plybook(&self, plies: &[PlyShape], ply_ids: &[u64], layout: &Layout) -> Result<Plybook> {
        self.layups_confirmed()?;
        ensure!(plies.len() == ply_ids.len(), "the nest does not say which project plies it was made from");
        let sets = self.job.sets.max(1);
        let mut cut_no = vec![0usize; layout.placements.len()];
        for (n, i) in cut_order(plies, layout).into_iter().enumerate() {
            cut_no[i] = n + 1;
        }
        // Each cut ply is taken out of this once, so none can be used twice.
        let mut cuts: HashMap<(usize, usize, u32), usize> = HashMap::new();
        for (i, p) in layout.placements.iter().enumerate() {
            ensure!(cuts.insert((p.shape_idx, p.variant_idx, p.copy), cut_no[i]).is_none(), "the nest has a ply twice; nest again");
        }
        let (source, source_ids, _) = self.plies_with_ids()?;
        let mut kits = Vec::new();
        for state in self.layup_states() {
            let mut steps = Vec::new();
            let mut used: Vec<(u64, f64, u32)> = Vec::new();
            let mut no = 0;
            for item in state.items {
                let (ply, angle_deg, note) = match item.step {
                    Step::Work { text } => {
                        steps.push(BookStep::Work(text));
                        continue;
                    }
                    Step::Ply { ply, angle_deg, note } => (ply, angle_deg, note),
                };
                no += 1;
                let nth = match used.iter_mut().find(|(id, a, _)| *id == ply && same_angle(*a, angle_deg)) {
                    Some(u) => {
                        u.2 += 1;
                        u.2
                    }
                    None => {
                        used.push((ply, angle_deg, 0));
                        0
                    }
                };
                let src = source_ids.iter().position(|&id| id == ply).ok_or_else(|| anyhow!("a layup ply is not in the nest"))?;
                let label = format!("{} {}°", source[src].shape.name, angle_text(angle_deg));
                let runs = piece_runs(&source[src], ply, angle_deg, &state.kit, plies, ply_ids, layout)?;
                // The nth such ply of a set, counted through the rows of the angle table.
                let mut k = nth;
                let mut found = None;
                for r in &runs {
                    ensure!(r.qty % sets == 0, "{label}: the nest was made for another number of sets");
                    let per_set = r.qty / sets;
                    if k < per_set {
                        found = Some((r, per_set));
                        break;
                    }
                    k -= per_set;
                }
                let (run, per_set) = found.ok_or_else(|| anyhow!("{label}: the nest has fewer plies than the layup"))?;
                let pieces = run
                    .pieces
                    .iter()
                    .map(|&(si, vi)| {
                        let nos = (0..sets)
                            .map(|s| cuts.remove(&(si, vi, s * per_set + k + 1)).ok_or_else(|| anyhow!("{label}: a ply of the layup is not in the nest")))
                            .collect::<Result<Vec<_>>>()?;
                        Ok(BookPiece { shape_idx: si, cuts: nos })
                    })
                    .collect::<Result<Vec<_>>>()?;
                steps.push(BookStep::Ply(BookPly { no, name: source[src].shape.name.clone(), angle_deg, note, pieces }));
            }
            kits.push(BookKit { kit: state.kit, notes: state.notes, steps });
        }
        ensure!(cuts.is_empty(), "{} cut plies are in no layup, so the plybook would not match the nest", cuts.len());
        Ok(Plybook { sets, kits })
    }
}

/// One row of a ply's angle table in the nest: its pieces and total quantity.
struct Run {
    /// (shape, variant) in the nested plies; one unless the row is split.
    pieces: Vec<(usize, usize)>,
    qty: u32,
}

/// The nested plies of one shape, angle and kit, a run per row of the angle
/// table. `split::expand` lists the rows that are not split first, then the
/// pieces of each split row.
fn piece_runs(src: &PlyShape, id: u64, angle: f64, kit: &Option<String>, plies: &[PlyShape], ids: &[u64], layout: &Layout) -> Result<Vec<Run>> {
    let mut found: Vec<(usize, usize)> = Vec::new();
    for (si, p) in plies.iter().enumerate().filter(|(si, _)| ids[*si] == id) {
        found.extend(p.variants.iter().enumerate().filter(|(_, v)| v.qty > 0 && same_angle(v.angle_deg, angle) && v.kit == *kit).map(|(vi, _)| (si, vi)));
    }
    let mut whole = Vec::new();
    let mut split = Vec::new();
    for v in src.variants.iter().filter(|v| same_angle(v.angle_deg, angle) && v.kit == *kit) {
        match crate::split::pieces(src, v, &layout.material)? {
            None => whole.push(1),
            Some(p) => split.push(p.len()),
        }
    }
    let mut runs = Vec::new();
    let mut rest = &found[..];
    for n in whole.into_iter().chain(split) {
        ensure!(rest.len() >= n, "{}: the nest has other pieces than the project", src.shape.name);
        let (pieces, r) = rest.split_at(n);
        rest = r;
        let qty = plies[pieces[0].0].variants[pieces[0].1].qty;
        ensure!(pieces.iter().all(|&(s, v)| plies[s].variants[v].qty == qty), "{}: the nest has other pieces than the project", src.shape.name);
        runs.push(Run { pieces: pieces.to_vec(), qty });
    }
    ensure!(rest.is_empty(), "{}: the nest has other pieces than the project", src.shape.name);
    Ok(runs)
}

fn count(list: &mut Vec<(String, usize)>, label: String) {
    match list.iter_mut().find(|(l, _)| *l == label) {
        Some(e) => e.1 += 1,
        None => list.push((label, 1)),
    }
}

/// A note or instruction on one line.
fn text(s: &str) -> Result<String> {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    ensure!(t.chars().count() <= MAX_TEXT, "a note or instruction is too long (at most {MAX_TEXT} characters)");
    Ok(t)
}

impl BookKit {
    pub fn plies(&self) -> usize {
        self.steps.iter().filter(|s| matches!(s, BookStep::Ply(_))).count()
    }
}

/// Lines for `plyroll layup`: the order of one kit as text.
pub fn describe(p: &Project, s: &LayupState) -> Vec<String> {
    let mut no = 0;
    s.items
        .iter()
        .map(|i| match &i.step {
            Step::Ply { ply, angle_deg, note } => {
                no += 1;
                let note = if note.is_empty() { String::new() } else { format!("  ({note})") };
                format!("{no:>4}  {}{note}{}", p.step_label(*ply, *angle_deg), if i.added { "  NEW, check its place" } else { "" })
            }
            Step::Work { text } => format!("   -  {text}"),
        })
        .collect()
}
