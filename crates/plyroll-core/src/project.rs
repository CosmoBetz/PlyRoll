//! A PlyRoll project (`*.plyroll`, JSON): imported ply shapes with their
//! 0° reference, angle variants and flags.
//!
//! The geometry is cached in the project, so it opens even when the DXFs have
//! moved. Re-importing a DXF keeps each part's 0° reference (matched by file
//! and part name) and flags it for a re-check if the outline changed. A ply
//! unrolled from a STEP file is matched by its faces (see `step`).
//! Source paths are stored relative to the project file.
//!
//! The project also holds the job settings (material, time, sets) and the
//! last nesting result together with the exact plies it was solved from, so
//! a result can be checked and exported even after the plies were edited
//! (it is then marked as out of date).

use crate::geom::{Affine, BBox, FlattenMode, Path, Pt, signed_area};
use crate::import::{ImportOptions, UnitsOverride, import_dxf, units_scale};
use crate::job::{RefSpec, make_names_unique, resolve_ref};
use crate::job::validate_material;
use crate::kits::Grouping;
use crate::materials::ExtraMaterial;
use crate::model::{Layout, Material, PlyShape, RefOrigin, Shape, Variant};
use crate::report::{RunInfo, Summary};
use crate::step::{Flat, Model, StepRef, is_step};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path as FsPath, PathBuf};

/// Newest project version this PlyRoll reads. A project is saved as version 1
/// unless it has several materials or plies from a STEP file: an older PlyRoll
/// would cut every ply from the first material, or try to read the model as a
/// DXF, so it must refuse the file.
pub const PROJECT_VERSION: u32 = 2;
pub const EXTENSION: &str = "plyroll";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ImportSettings {
    pub units: UnitsOverride,
    pub join_tol: f64,
    pub gap_tol: f64,
    pub curve_tol: f64,
}

impl Default for ImportSettings {
    fn default() -> Self {
        let d = ImportOptions::default();
        Self { units: d.units, join_tol: d.join_tol, gap_tol: d.gap_tol, curve_tol: d.curve_tol }
    }
}

impl ImportSettings {
    /// Largest join or gap tolerance accepted, mm.
    pub const MAX_TOL: f64 = 5.0;

    pub fn validate(&self) -> Result<()> {
        let ok = |v: f64| v.is_finite() && v > 0.0 && v <= Self::MAX_TOL;
        if !ok(self.join_tol) {
            bail!("join tolerance must be more than 0 and at most {} mm", Self::MAX_TOL);
        }
        if !ok(self.gap_tol) || self.gap_tol < self.join_tol {
            bail!("gap tolerance must be at least the join tolerance and at most {} mm", Self::MAX_TOL);
        }
        if !(self.curve_tol.is_finite() && self.curve_tol > 0.0 && self.curve_tol <= 1.0) {
            bail!("curve tolerance must be more than 0 and at most 1 mm");
        }
        Ok(())
    }

    pub fn options(&self) -> ImportOptions {
        ImportOptions { units: self.units, join_tol: self.join_tol, gap_tol: self.gap_tol, curve_tol: self.curve_tol, ..ImportOptions::default() }
    }
}

/// 0° reference axis of a ply shape, degrees from drawing X (CCW), kept in (−90, 90].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reference {
    pub deg: f64,
    pub origin: RefOrigin,
}

/// Translation-invariant fingerprint of an imported outline. Deliberately not
/// rotation-invariant: the 0° reference is stored in drawing coordinates, so a
/// part that was rotated in CAD must be re-checked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Signature {
    pub area: f64,
    pub perimeter: f64,
    pub width: f64,
    pub height: f64,
    /// Centroid relative to the bounding box minimum.
    pub cx: f64,
    pub cy: f64,
    pub holes: usize,
}

impl Signature {
    pub fn of(shape: &Shape) -> Self {
        let pts = shape.outer.flatten(0.01, FlattenMode::Inscribed);
        let bb = BBox::of(&pts);
        let n = pts.len();
        let (mut a2, mut cx, mut cy, mut per) = (0.0, 0.0, 0.0, 0.0);
        for i in 0..n {
            let (p, q) = (pts[i].sub(bb.min), pts[(i + 1) % n].sub(bb.min));
            let cr = p.x * q.y - q.x * p.y;
            a2 += cr;
            cx += (p.x + q.x) * cr;
            cy += (p.y + q.y) * cr;
            per += p.dist(q);
        }
        let (cx, cy) = if a2.abs() > 1e-12 { (cx / (3.0 * a2), cy / (3.0 * a2)) } else { (0.0, 0.0) };
        Signature { area: shape.area(0.01), perimeter: per, width: bb.width(), height: bb.height(), cx, cy, holes: shape.holes.len() }
    }

    pub fn matches(&self, o: &Signature) -> bool {
        let close = |a: f64, b: f64| (a - b).abs() <= 0.01 + 1e-5 * a.abs().max(b.abs());
        self.holes == o.holes
            && close(self.area.sqrt(), o.area.sqrt())
            && close(self.perimeter, o.perimeter)
            && close(self.width, o.width)
            && close(self.height, o.height)
            && close(self.cx, o.cx)
            && close(self.cy, o.cy)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectPly {
    /// Stable id inside the project (UI selection, commands).
    pub id: u64,
    /// Part name assigned by the importer (`stem` or `stem#n`); with
    /// `shape.source_file` it identifies the part on re-import.
    pub part: String,
    /// Geometry; already mirrored when `shape.mirrored_on_import` is set.
    /// `shape.name` is the display name.
    pub shape: Shape,
    pub reference: Option<Reference>,
    /// The user has set or accepted the 0° reference.
    pub confirmed: bool,
    /// Why the reference needs a look (outline changed, mirrored, ...).
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub cosmetic: bool,
    #[serde(default)]
    pub variants: Vec<Variant>,
    /// Fingerprint of the outline as imported (unmirrored).
    pub signature: Signature,
    /// The faces of the 3D model it was unrolled from; None for a DXF part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<StepRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlyStatus {
    /// No 0° reference yet.
    Unset,
    /// A reference exists but must be looked at.
    Check,
    Ok,
}

impl ProjectPly {
    pub fn status(&self) -> PlyStatus {
        match (self.reference, self.confirmed) {
            (None, _) => PlyStatus::Unset,
            (Some(_), false) => PlyStatus::Check,
            (Some(_), true) => PlyStatus::Ok,
        }
    }

    pub fn total_qty(&self) -> u32 {
        self.variants.iter().map(|v| v.qty).sum()
    }

    fn set_reference(&mut self, deg: f64, origin: RefOrigin) {
        let deg = norm_axis(deg);
        if self.reference.is_some_and(|r| (r.deg - deg).abs() > 1e-9) {
            self.relax_splits();
        }
        self.reference = Some(Reference { deg, origin });
        self.confirmed = true;
        self.note = None;
    }

    /// Hand-placed cut lines only hold for the outline and fibre direction
    /// they were placed on; after a change they become automatic again.
    fn relax_splits(&mut self) {
        for v in &mut self.variants {
            if let Some(s) = &v.split {
                v.split = Some(s.relaxed());
            }
        }
    }
}

/// How the user picks a 0° reference.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum RefPick {
    /// Typed angle, degrees from drawing X.
    Angle { deg: f64 },
    DrawingX,
    DrawingY,
    LongestEdge,
    BoundingBox,
    /// The line on a FIBRE / 0DEG layer.
    Layer,
    /// A straight edge: `contour` 0 = outline, k = hole k−1; `seg` = segment index.
    Edge { contour: usize, seg: usize },
    /// Direction from point `a` to point `b`, drawing coordinates.
    Points { a: Pt, b: Pt },
    /// Turn the current reference by `delta` degrees.
    Rotate { delta: f64 },
    /// Accept the current reference as it is.
    Confirm,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ImportReport {
    pub added: usize,
    pub unchanged: usize,
    /// Outline changed; reference kept but flagged.
    pub changed: usize,
    /// Same outline at a new scale (units changed); reference kept, not flagged.
    pub rescaled: usize,
    pub warnings: Vec<String>,
}

/// A DXF or STEP file the project's plies come from.
#[derive(Clone, Debug, Serialize)]
pub struct SourceFile {
    pub path: PathBuf,
    pub found: bool,
    /// `$INSUNITS` of the file ("mm", "inch", … or "none"); None when it cannot be read.
    pub file_units: Option<String>,
    pub plies: usize,
}

/// Nesting settings stored with the project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct JobSettings {
    /// Copy of the chosen library material, so the project nests the same
    /// way later even if the library changes.
    pub material: Option<Material>,
    /// Materials after the first (see `materials`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub more_materials: Vec<ExtraMaterial>,
    /// Optimisation time, seconds; for each material.
    pub time_s: u64,
    /// Complete layups to cut: every quantity is multiplied by this.
    pub sets: u32,
    /// All plies mixed, or one section of roll per kit.
    pub grouping: Grouping,
    /// Id of the roll in the inventory the first material is cut from. Not part of the
    /// result fingerprint: picking a roll does not change the layout.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roll: Option<String>,
    /// Also export 1:1 templates on this paper.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub templates: Option<crate::template::Paper>,
    /// Also export a DXF of every ply at every angle, for the plybook.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ply_drawings: Option<crate::drawings::PlyDrawings>,
    /// Also export plybook.pdf; needs a confirmed layup order for every kit.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub plybook: bool,
}

impl Default for JobSettings {
    fn default() -> Self {
        Self { material: None, more_materials: Vec::new(), time_s: 60, sets: 1, grouping: Grouping::Global, roll: None, templates: None, ply_drawings: None, plybook: false }
    }
}

pub const MAX_TIME_S: u64 = 3600;
pub const MAX_SETS: u32 = 1000;

/// Exactly what the solver is given.
#[derive(Clone, Debug)]
pub struct NestInput {
    /// Plies with quantities already multiplied by the number of sets.
    pub plies: Vec<PlyShape>,
    /// Project ply id of each entry in `plies`.
    pub ply_ids: Vec<u64>,
    pub material: Material,
    pub grouping: Grouping,
    pub warnings: Vec<String>,
    pub fingerprint: String,
}

/// A finished nest with the plies it was solved from. Placements index into
/// `plies`, never into the live project, so later edits cannot scramble them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NestResult {
    pub fingerprint: String,
    pub plies: Vec<PlyShape>,
    pub ply_ids: Vec<u64>,
    pub layout: Layout,
    pub summary: Summary,
    pub run: RunInfo,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Placements locked against hand edits (indices into `layout.placements`, sorted).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locked: Vec<usize>,
}

impl NestResult {
    pub fn new(input: NestInput, layout: Layout, run: RunInfo) -> Self {
        let summary = crate::report::summarize(&input.plies, &layout);
        NestResult { fingerprint: input.fingerprint, plies: input.plies, ply_ids: input.ply_ids, layout, summary, run, warnings: input.warnings, locked: vec![] }
    }
}

/// Whether the stored result still matches the project.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Freshness {
    pub fresh: bool,
    /// Why it is out of date.
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub import: ImportSettings,
    #[serde(default)]
    pub next_id: u64,
    pub plies: Vec<ProjectPly>,
    #[serde(default)]
    pub job: JobSettings,
    /// Layup order per kit (see `layup`). Not part of the result fingerprint.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layups: Vec<crate::layup::Layup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<NestResult>,
    /// Results of the other materials.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more_results: Vec<NestResult>,
}

impl Project {
    pub fn new(name: impl Into<String>) -> Self {
        Project {
            version: PROJECT_VERSION,
            name: name.into(),
            import: ImportSettings::default(),
            next_id: 1,
            plies: Vec::new(),
            job: JobSettings::default(),
            layups: Vec::new(),
            result: None,
            more_results: Vec::new(),
        }
    }

    pub fn load(path: &FsPath) -> Result<Project> {
        let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        let mut p: Project = serde_json::from_str(&text).with_context(|| format!("{} is not a PlyRoll project", path.display()))?;
        if p.version > PROJECT_VERSION {
            bail!("{} was written by a newer PlyRoll (project version {})", path.display(), p.version);
        }
        let base = abs_parent(path);
        for ply in &mut p.plies {
            ply.shape.source_file = canon(&base.join(&ply.shape.source_file));
            p.next_id = p.next_id.max(ply.id + 1);
        }
        for r in p.result.iter_mut().chain(&mut p.more_results) {
            for ply in &mut r.plies {
                ply.shape.source_file = canon(&base.join(&ply.shape.source_file));
            }
        }
        p.check_materials().with_context(|| format!("{} cannot be opened", path.display()))?;
        Ok(p)
    }

    /// Writes the project; source paths become relative to the project file.
    pub fn save(&self, path: &FsPath) -> Result<()> {
        let base = abs_parent(path);
        let mut out = self.clone();
        out.version = if self.multi() || self.plies.iter().any(|p| p.step.is_some()) { 2 } else { 1 };
        for ply in &mut out.plies {
            ply.shape.source_file = relative_to(&ply.shape.source_file, &base);
        }
        for r in out.result.iter_mut().chain(&mut out.more_results) {
            for ply in &mut r.plies {
                ply.shape.source_file = relative_to(&ply.shape.source_file, &base);
            }
        }
        let text = serde_json::to_string_pretty(&out)?;
        let tmp = path.with_extension("plyroll.tmp");
        std::fs::write(&tmp, text).with_context(|| format!("cannot write {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))?;
        Ok(())
    }

    pub fn ply(&self, id: u64) -> Result<&ProjectPly> {
        self.plies.iter().find(|p| p.id == id).ok_or_else(|| anyhow!("no ply with id {id}"))
    }

    fn ply_mut(&mut self, id: u64) -> Result<&mut ProjectPly> {
        self.plies.iter_mut().find(|p| p.id == id).ok_or_else(|| anyhow!("no ply with id {id}"))
    }

    /// Adds a ply unrolled from picked faces of a 3D model. Its 0° is not set
    /// yet: x of the pattern is the model's X, which need not be the 0° axis.
    pub fn add_step_ply(&mut self, model: &Model, flat: &Flat, name: &str) -> Result<u64> {
        let name = name.trim();
        if name.is_empty() {
            bail!("name must not be empty");
        }
        let id = self.next_id;
        self.next_id += 1;
        let shape = step_shape(&canon(&model.file), flat, self.free_name(name));
        self.plies.push(ProjectPly {
            id,
            part: format!("faces-{id}"),
            reference: None,
            confirmed: false,
            note: None,
            cosmetic: false,
            variants: Vec::new(),
            signature: Signature::of(&shape),
            shape,
            step: Some(flat.source.clone()),
        });
        Ok(id)
    }

    /// Gives a ply the outline of newly picked faces and keeps its name,
    /// angles and place in the layup. A 0° it has must be looked at again.
    pub fn repick_step_ply(&mut self, id: u64, model: &Model, flat: &Flat) -> Result<()> {
        let ply = self.ply_mut(id)?;
        let shape = step_shape(&canon(&model.file), flat, ply.shape.name.clone());
        ply.part = format!("faces-{id}");
        ply.signature = Signature::of(&shape);
        ply.shape = shape;
        ply.step = Some(flat.source.clone());
        ply.relax_splits();
        ply.confirmed = false;
        ply.note = ply.reference.map(|_| "new faces picked; check the 0° reference".into());
        Ok(())
    }

    /// `name`, or `name 2`, `name 3`, … when a ply has it already.
    fn free_name(&self, name: &str) -> String {
        let taken = |n: &str| self.plies.iter().any(|p| p.shape.name == n);
        std::iter::once(name.to_string()).chain((2..).map(|k| format!("{name} {k}"))).find(|n| !taken(n)).unwrap_or_default()
    }

    /// Refreshes the plies of a STEP file. Only picked faces are read, and a
    /// face that is no longer there leaves its ply as it was, flagged.
    fn reload_step(&mut self, file: &FsPath, rep: &mut ImportReport) -> Result<()> {
        let model = Model::load(file)?;
        let fname = file.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        rep.warnings.extend(model.warnings.iter().map(|w| format!("{fname}: {w}")));
        let tol = self.import.curve_tol;
        for ply in self.plies.iter_mut().filter(|p| p.shape.source_file == file) {
            let Some(src) = &ply.step else { continue };
            let found = model.locate(src).ok_or_else(|| "the faces it was made from have changed".to_string());
            let flat = found.and_then(|(faces, outside)| model.flatten(&faces, !outside, tol).map_err(|e| e.message));
            match flat {
                Ok(flat) => {
                    let new = step_shape(file, &flat, ply.shape.name.clone());
                    let sig = Signature::of(&new);
                    if sig.matches(&ply.signature) {
                        rep.unchanged += 1;
                        continue;
                    }
                    ply.signature = sig;
                    ply.shape = if ply.shape.mirrored_on_import { mirror_shape(&new) } else { new };
                    ply.relax_splits();
                    if ply.reference.is_some() {
                        ply.confirmed = false;
                        ply.note = Some("outline changed in the 3D model; check the 0° reference".into());
                    }
                    rep.changed += 1;
                }
                Err(why) => {
                    ply.confirmed = false;
                    ply.note = Some(format!("{why}; pick them again in the 3D view"));
                    rep.warnings.push(format!("{fname}: '{}' keeps its old outline: {why}", ply.shape.name));
                    rep.changed += 1;
                }
            }
        }
        Ok(())
    }

    /// Imports DXF files. Parts already in the project (same file and part
    /// name) keep their reference, variants and flags; their geometry is
    /// refreshed and flagged for a re-check when the outline changed.
    pub fn import_files(&mut self, files: &[PathBuf]) -> Result<ImportReport> {
        self.import_inner(files, true, None)
    }

    /// `add_new`: also add parts that are not in the project yet.
    /// `rescale`: per file, the factor by which a units change scales it; an
    /// outline that matches the stored one times that factor is not a change.
    fn import_inner(&mut self, files: &[PathBuf], add_new: bool, rescale: Option<&BTreeMap<PathBuf, f64>>) -> Result<ImportReport> {
        let mut rep = ImportReport::default();
        let mut not_added = 0;
        let opts = self.import.options();
        for file in files {
            let file = canon(file);
            if is_step(&file) {
                if self.plies.iter().any(|p| p.shape.source_file == file) {
                    self.reload_step(&file, &mut rep)?;
                    continue;
                }
                bail!("{} is a 3D model: open it in the app's 3D view and pick the faces of each ply", file.display());
            }
            let res = import_dxf(&file, &opts)?;
            let fname = file.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            rep.warnings.extend(res.warnings.into_iter().map(|w| format!("{fname}: {w}")));
            let mut seen = BTreeSet::new();
            for shape in res.shapes {
                let part = shape.name.clone();
                seen.insert(part.clone());
                let sig = Signature::of(&shape);
                if let Some(ply) = self.plies.iter_mut().find(|p| p.shape.source_file == file && p.part == part) {
                    let name = std::mem::take(&mut ply.shape.name);
                    let mirrored = ply.shape.mirrored_on_import;
                    let new_shape = if mirrored { mirror_shape(&shape) } else { shape };
                    let old_shape = std::mem::replace(&mut ply.shape, new_shape);
                    ply.shape.name = name;
                    if sig.matches(&ply.signature) {
                        rep.unchanged += 1;
                    } else if let Some(&k) = rescale.and_then(|m| m.get(&file)).filter(|&&k| k != 1.0)
                        && sig.matches(&rescaled_signature(&old_shape, k))
                    {
                        // A uniform scale keeps every direction, so the 0° reference still holds.
                        ply.signature = sig;
                        ply.relax_splits();
                        rep.rescaled += 1;
                    } else {
                        ply.signature = sig;
                        ply.relax_splits();
                        if ply.reference.is_some() {
                            ply.confirmed = false;
                            ply.note = Some("outline changed in the DXF; check the 0° reference".into());
                        }
                        rep.changed += 1;
                    }
                } else if !add_new {
                    not_added += 1;
                } else {
                    let id = self.next_id;
                    self.next_id += 1;
                    let mut ply = ProjectPly {
                        id,
                        part,
                        reference: None,
                        confirmed: false,
                        note: None,
                        cosmetic: false,
                        variants: Vec::new(),
                        signature: sig,
                        shape,
                        step: None,
                    };
                    if let Some(d) = ply.shape.layer_ref_deg {
                        ply.set_reference(d, RefOrigin::FromLayer);
                    }
                    self.plies.push(ply);
                    rep.added += 1;
                }
            }
            for ply in self.plies.iter_mut().filter(|p| p.shape.source_file == file && !seen.contains(&p.part)) {
                ply.note = Some(format!("part '{}' is no longer in {fname}", ply.part));
                rep.warnings.push(format!("{}: part '{}' is no longer in the file", fname, ply.part));
            }
        }
        if not_added > 0 {
            rep.warnings.push(format!("{not_added} part(s) in the files are not in the project; Reload DXFs adds them"));
        }
        Ok(rep)
    }

    /// Changes the import settings and re-reads every source DXF with them,
    /// in place: no parts are added. After a units change, a ply whose outline
    /// only changed scale keeps its confirmed 0°. Every source file must be
    /// found and import, so the project is never left half at the old settings.
    /// Tolerances are in mm after scaling, so a larger unit can open small gaps.
    pub fn set_import(&mut self, settings: ImportSettings) -> Result<ImportReport> {
        settings.validate()?;
        let files: BTreeSet<PathBuf> = self.plies.iter().map(|p| p.shape.source_file.clone()).collect();
        let missing: Vec<String> = files.iter().filter(|f| !f.exists()).map(|f| f.display().to_string()).collect();
        if !missing.is_empty() {
            bail!("cannot re-read the plies with new import settings; not found: {}", missing.join(", "));
        }
        let mut scale = BTreeMap::new();
        if settings.units != self.import.units {
            // A STEP file names its own unit; the override is for DXFs.
            for f in files.iter().filter(|f| !is_step(f)) {
                let k = units_scale(settings.units, f)? / units_scale(self.import.units, f)?;
                scale.insert(f.clone(), k);
            }
        }
        // Work on a copy, so a file that no longer imports leaves everything as it was.
        let mut next = self.clone();
        next.import = settings;
        let files: Vec<PathBuf> = files.into_iter().collect();
        let rep = next.import_inner(&files, false, Some(&scale)).context(
            "the DXFs no longer import with these settings, so nothing was changed. A larger unit turns small gaps into larger ones in mm: try a larger gap tolerance",
        )?;
        *self = next;
        Ok(rep)
    }

    /// The DXFs the plies come from, with the units each file declares.
    pub fn sources(&self) -> Vec<SourceFile> {
        let mut files: Vec<SourceFile> = Vec::new();
        for p in &self.plies {
            match files.iter_mut().find(|f| f.path == p.shape.source_file) {
                Some(f) => f.plies += 1,
                None => {
                    let path = p.shape.source_file.clone();
                    let found = path.exists();
                    let file_units = match found {
                        true if is_step(&path) => crate::step::file_unit(&path).ok(),
                        true => crate::import::file_units(&path).ok(),
                        false => None,
                    };
                    files.push(SourceFile { path, found, file_units, plies: 1 });
                }
            }
        }
        files
    }

    /// Builds a project from CSV job rows (same result as `load_job`).
    pub fn from_job(name: impl Into<String>, rows: &[crate::job::JobRow], import: ImportSettings) -> Result<(Project, Vec<String>)> {
        let mut proj = Project::new(name);
        proj.import = import;
        let mut warnings = Vec::new();
        for row in rows {
            let before: BTreeSet<u64> = proj.plies.iter().map(|p| p.id).collect();
            let rep = proj.import_files(std::slice::from_ref(&row.file)).with_context(|| format!("job line {}", row.line))?;
            warnings.extend(rep.warnings);
            let ids: Vec<u64> = proj.plies.iter().map(|p| p.id).filter(|id| !before.contains(id)).collect();
            if ids.is_empty() {
                warnings.push(format!("job line {}: {} is already in the project", row.line, row.file.display()));
                continue;
            }
            proj.set_mirrored(&ids, row.mirror)?;
            let pick = match &row.ref_spec {
                RefSpec::Angle(d) => RefPick::Angle { deg: *d },
                RefSpec::DrawingX => RefPick::DrawingX,
                RefSpec::DrawingY => RefPick::DrawingY,
                RefSpec::LongestEdge => RefPick::LongestEdge,
                RefSpec::BoundingBox => RefPick::BoundingBox,
                RefSpec::Layer => RefPick::Layer,
            };
            proj.set_reference(&ids, &pick).with_context(|| format!("job line {}", row.line))?;
            let variants: Vec<Variant> = row.variants.iter().map(|&(angle_deg, qty)| Variant { angle_deg, qty, kit: row.kit.clone(), split: None, material: None }).collect();
            proj.set_variants(&ids, &variants)?;
            proj.set_cosmetic(&ids, row.cosmetic)?;
            if let Some(n) = &row.name {
                let multi = ids.len() > 1;
                for &id in &ids {
                    let part = proj.ply(id)?.part.clone();
                    let suffix = if multi { part.rsplit_once('#').map(|x| format!("#{}", x.1)).unwrap_or_default() } else { String::new() };
                    proj.rename(id, &format!("{n}{suffix}"))?;
                }
            }
        }
        Ok((proj, warnings))
    }

    /// Re-imports every source file of the project.
    pub fn reload(&mut self) -> Result<ImportReport> {
        let files: BTreeSet<PathBuf> = self.plies.iter().map(|p| p.shape.source_file.clone()).collect();
        let (found, missing): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|f| f.exists());
        let mut rep = self.import_files(&found)?;
        rep.warnings.extend(missing.iter().map(|f| format!("{} not found; keeping the stored geometry", f.display())));
        Ok(rep)
    }

    /// Applies a reference pick to plies. Edge and point picks need exactly one ply.
    pub fn set_reference(&mut self, ids: &[u64], pick: &RefPick) -> Result<()> {
        if matches!(pick, RefPick::Edge { .. } | RefPick::Points { .. }) && ids.len() != 1 {
            bail!("pick an edge or two points on one ply at a time");
        }
        // Validate all first so a bulk action applies to all or none.
        let mut updates = Vec::new();
        for &id in ids {
            let ply = self.ply(id)?;
            let spec = |s: RefSpec| resolve_ref(&s, &ply.shape).map(Some);
            let r: Option<(f64, RefOrigin)> = match pick {
                RefPick::Angle { deg } => spec(RefSpec::Angle(*deg))?,
                RefPick::DrawingX => spec(RefSpec::DrawingX)?,
                RefPick::DrawingY => spec(RefSpec::DrawingY)?,
                RefPick::LongestEdge => spec(RefSpec::LongestEdge)?,
                RefPick::BoundingBox => spec(RefSpec::BoundingBox)?,
                RefPick::Layer => spec(RefSpec::Layer)?,
                RefPick::Edge { contour, seg } => {
                    let path = contour_of(&ply.shape, *contour).ok_or_else(|| anyhow!("{}: no contour {contour}", ply.shape.name))?;
                    if *seg >= path.seg_count() {
                        bail!("{}: no edge {seg}", ply.shape.name);
                    }
                    let (a, b, bulge) = path.seg(*seg);
                    if bulge.abs() > 1e-12 {
                        bail!("{}: edge {seg} is an arc; pick a straight edge or two points", ply.shape.name);
                    }
                    Some((dir_deg(a, b)?, RefOrigin::Manual))
                }
                RefPick::Points { a, b } => Some((dir_deg(*a, *b)?, RefOrigin::Manual)),
                RefPick::Rotate { delta } => {
                    let cur = ply.reference.ok_or_else(|| anyhow!("{}: set a 0° reference before turning it", ply.shape.name))?;
                    Some((cur.deg + delta, RefOrigin::Manual))
                }
                RefPick::Confirm => {
                    if ply.reference.is_none() {
                        bail!("{}: no 0° reference to confirm", ply.shape.name);
                    }
                    None
                }
            };
            updates.push((id, r));
        }
        for (id, r) in updates {
            let ply = self.ply_mut(id)?;
            match r {
                Some((deg, origin)) => ply.set_reference(deg, origin),
                None => {
                    ply.confirmed = true;
                    ply.note = None;
                }
            }
        }
        Ok(())
    }

    /// Sets the angle list of plies. A hand-placed split is kept only on the
    /// ply it was placed on and at the same angle; anywhere else it becomes
    /// automatic (so a list applied to several plies never copies one ply's
    /// cut lines onto another).
    pub fn set_variants(&mut self, ids: &[u64], variants: &[Variant]) -> Result<()> {
        for v in variants {
            if !v.angle_deg.is_finite() || v.angle_deg.abs() > 360.0 {
                bail!("ply angle {} is not valid", v.angle_deg);
            }
            if let Some(s) = &v.split {
                s.validate()?;
            }
        }
        let mut variants = variants.to_vec();
        for v in &mut variants {
            v.material = self.material_key(v.material.as_deref())?;
        }
        for &id in ids {
            let ply = self.ply_mut(id)?;
            let mut next = variants.clone();
            for v in &mut next {
                if let Some(s @ crate::split::Split::Manual { .. }) = &v.split {
                    let own = ply.variants.iter().any(|o| (o.angle_deg - v.angle_deg).abs() < 1e-9 && o.split.as_ref() == Some(s));
                    if !own {
                        v.split = Some(s.relaxed());
                    }
                }
            }
            ply.variants = next;
        }
        Ok(())
    }

    /// Sets (or with `None` removes) the split of one angle variant.
    pub fn set_split(&mut self, id: u64, variant: usize, split: Option<crate::split::Split>) -> Result<()> {
        if let Some(s) = &split {
            s.validate()?;
        }
        let ply = self.ply_mut(id)?;
        let name = ply.shape.name.clone();
        let v = ply.variants.get_mut(variant).ok_or_else(|| anyhow!("{name} has no angle {variant}"))?;
        v.split = split;
        Ok(())
    }

    /// Gives every angle that is wider than the roll (and not split yet) an
    /// automatic split, each on the roll it is cut from (`material` replaces
    /// the first one). Plies without a confirmed 0° are skipped. Returns how
    /// many angles were split.
    pub fn auto_split(&mut self, material: Option<&Material>) -> Result<usize> {
        let first = match material.or(self.job.material.as_ref()) {
            Some(m) => m.clone(),
            None => bail!("choose a material for this project first"),
        };
        let more: Vec<Material> = self.job.more_materials.iter().map(|x| x.material.clone()).collect();
        let mut n = 0;
        for p in &mut self.plies {
            let (Some(r), true) = (p.reference, p.confirmed) else { continue };
            for v in &mut p.variants {
                let material = v.material.as_ref().and_then(|k| more.iter().find(|m| m.name == *k)).unwrap_or(&first);
                if v.qty > 0 && v.split.is_none() && !crate::split::fits(&p.shape.outer, r.deg + v.angle_deg, material, p.cosmetic) {
                    v.split = Some(crate::split::Split::Auto { overlap: 0.0, pieces: None });
                    n += 1;
                }
            }
        }
        Ok(n)
    }

    pub fn set_cosmetic(&mut self, ids: &[u64], on: bool) -> Result<()> {
        for &id in ids {
            self.ply_mut(id)?.cosmetic = on;
        }
        Ok(())
    }

    /// Mirrors the geometry once (CAD shows the other face). The reference is
    /// mirrored too but must be confirmed again.
    pub fn set_mirrored(&mut self, ids: &[u64], on: bool) -> Result<()> {
        for &id in ids {
            let ply = self.ply_mut(id)?;
            if ply.shape.mirrored_on_import == on {
                continue;
            }
            ply.shape = mirror_shape(&ply.shape);
            ply.shape.mirrored_on_import = on;
            ply.relax_splits();
            if let Some(r) = ply.reference {
                ply.reference = Some(Reference { deg: norm_axis(-r.deg), origin: r.origin });
                ply.confirmed = false;
                ply.note = Some(if on { "mirrored; check the 0° reference" } else { "mirror removed; check the 0° reference" }.into());
            }
        }
        Ok(())
    }

    pub fn rename(&mut self, id: u64, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            bail!("name must not be empty");
        }
        self.ply_mut(id)?.shape.name = name.to_string();
        Ok(())
    }

    pub fn remove(&mut self, ids: &[u64]) {
        self.plies.retain(|p| !ids.contains(&p.id));
    }

    /// Plies ready for nesting. Plies without quantities are left out (with a
    /// warning); a missing or unconfirmed 0° reference is an error.
    pub fn to_plies(&self) -> Result<(Vec<PlyShape>, Vec<String>)> {
        let (plies, _, warnings) = self.plies_with_ids(None)?;
        Ok((plies, warnings))
    }

    /// With `only`, the rows cut from that material (None = the first), with
    /// the material taken off them. Names are made unique over the whole
    /// project, so a ply has the same name in every nest.
    pub(crate) fn plies_with_ids(&self, only: Option<&Option<String>>) -> Result<(Vec<PlyShape>, Vec<u64>, Vec<String>)> {
        let on = |v: &Variant| only.is_none_or(|k| v.material == *k);
        let mut out = Vec::new();
        let mut ids = Vec::new();
        let mut warnings = Vec::new();
        let mut blocked = Vec::new();
        for p in &self.plies {
            if p.total_qty() == 0 {
                // Without rows it belongs to the first material.
                if p.variants.iter().any(on) || (p.variants.is_empty() && only.is_none_or(|k| k.is_none())) {
                    warnings.push(format!("{}: no quantities set; left out", p.shape.name));
                }
                continue;
            }
            let r = p.reference.unwrap_or(Reference { deg: 0.0, origin: RefOrigin::Manual });
            ids.push(p.id);
            out.push(PlyShape {
                shape: p.shape.clone(),
                ref_deg: r.deg,
                ref_origin: r.origin,
                cosmetic: p.cosmetic,
                variants: p.variants.iter().filter(|v| v.qty > 0 && on(v)).cloned().collect(),
            });
            if out.last().is_some_and(|o| o.variants.is_empty()) {
                continue;
            }
            match (p.reference, p.confirmed) {
                (Some(_), true) => {}
                (None, _) => blocked.push(format!("{} (no 0° reference)", p.shape.name)),
                (Some(_), false) => blocked.push(format!("{} ({})", p.shape.name, p.note.as_deref().unwrap_or("0° reference not confirmed"))),
            }
        }
        if !blocked.is_empty() {
            bail!("set the 0° reference before nesting:\n  {}", blocked.join("\n  "));
        }
        make_names_unique(&mut out);
        let mut cut = out.iter().map(|p| !p.variants.is_empty()).collect::<Vec<_>>().into_iter();
        ids.retain(|_| cut.next().unwrap_or(false));
        out.retain(|p| !p.variants.is_empty());
        if out.is_empty() {
            match only {
                Some(k) if self.multi() => bail!("no plies are cut from {} yet; set the material in the ply angle table", self.material_name(k)),
                _ => bail!("no plies with quantities in the project"),
            }
        }
        if only.is_some() {
            for v in out.iter_mut().flat_map(|p| &mut p.variants) {
                v.material = None;
            }
        }
        Ok((out, ids, warnings))
    }

    /// The solver input for the plies of the first material: confirmed plies
    /// with quantities times the number of sets, on it (or on `material`).
    pub fn nest_input(&self, material: Option<&Material>) -> Result<NestInput> {
        match material.or(self.job.material.as_ref()) {
            Some(m) => self.input_for(&None, m.clone()),
            None => bail!("choose a material for this project first"),
        }
    }

    /// The solver input for the plies cut from the material called `name`.
    pub fn nest_input_on(&self, name: &str) -> Result<NestInput> {
        let slot = self.slot(name).ok_or_else(|| anyhow!("{name} is not a material of this project"))?;
        self.input_for(&slot.key.map(Into::into), slot.material.clone())
    }

    fn input_for(&self, key: &Option<String>, material: Material) -> Result<NestInput> {
        validate_material(&material)?;
        let sets = self.job.sets.max(1);
        let (mut plies, ply_ids, warnings) = self.plies_with_ids(Some(key))?;
        if sets > 1 {
            for p in &mut plies {
                for v in &mut p.variants {
                    v.qty *= sets;
                }
            }
        }
        // Split angles become one ply per piece.
        let (plies, ply_ids) = crate::split::expand(&plies, &ply_ids, &material)?;
        let wide = crate::split::too_wide(&plies, &material);
        if !wide.is_empty() {
            bail!(
                "wider than the roll ({:.0} mm usable); split {} in the Plies view:\n  {}",
                material.usable_width(),
                if wide.len() == 1 { "it" } else { "them" },
                wide.join("\n  ")
            );
        }
        let grouping = self.job.grouping;
        let fingerprint = fingerprint(&plies, &ply_ids, &material, grouping);
        Ok(NestInput { plies, ply_ids, material, grouping, warnings, fingerprint })
    }

    /// Is the stored result still what nesting the project now would solve?
    pub fn freshness(&self) -> Option<Freshness> {
        self.result.as_ref().map(|r| self.check_result(r))
    }

    /// Like `freshness`, for a result kept outside the project.
    pub fn check_result(&self, r: &NestResult) -> Freshness {
        // A result on a material that is gone never matches the first one's input.
        let name = &r.layout.material.name;
        match if self.slot(name).is_some() { self.nest_input_on(name) } else { self.nest_input(None) } {
            Ok(input) if input.fingerprint == r.fingerprint => Freshness { fresh: true, reason: None },
            Ok(_) => Freshness { fresh: false, reason: Some("plies, quantities, sets, material or kit grouping changed since this nest".into()) },
            Err(e) => Freshness { fresh: false, reason: Some(format!("{e:#}")) },
        }
    }

    pub fn set_job(&mut self, job: JobSettings) -> Result<()> {
        if job.sets == 0 || job.sets > MAX_SETS {
            bail!("sets must be between 1 and {MAX_SETS}");
        }
        if job.time_s == 0 || job.time_s > MAX_TIME_S {
            bail!("time must be between 1 s and {MAX_TIME_S} s");
        }
        if let Some(p) = &job.templates {
            p.validate()?;
        }
        if job.roll.as_deref().is_some_and(|r| r.trim().is_empty()) {
            bail!("a roll id must not be empty");
        }
        let old = std::mem::replace(&mut self.job, job);
        if let Err(e) = self.check_materials() {
            self.job = old;
            return Err(e);
        }
        Ok(())
    }
}

/// Identifies a solver input. Source paths and how the 0° was picked do not
/// change the nest, so they are left out (a moved project keeps its result).
/// Global nests hash exactly as before kit grouping existed, so their saved
/// results stay current.
fn fingerprint(plies: &[PlyShape], ids: &[u64], material: &Material, grouping: Grouping) -> String {
    let mut plies = plies.to_vec();
    for p in &mut plies {
        p.shape.source_file = PathBuf::new();
        p.ref_origin = RefOrigin::Manual;
    }
    let json = match grouping {
        Grouping::Global => serde_json::to_string(&(&plies, ids, material)),
        g => serde_json::to_string(&(&plies, ids, material, g)),
    }
    .unwrap_or_default();
    // FNV-1a, 64 bit: stable across Rust versions, unlike DefaultHasher.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in json.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Axis direction normalised to (−90, 90]; fibre axes are symmetric under 180°.
pub fn norm_axis(deg: f64) -> f64 {
    let r = (deg + 90.0).rem_euclid(180.0) - 90.0;
    let r = if r <= -90.0 + 1e-9 { 90.0 } else { r };
    // Clean up float noise from atan2 (e.g. 44.99999999 -> 45).
    let rounded = (r * 1e6).round() / 1e6;
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn dir_deg(a: Pt, b: Pt) -> Result<f64> {
    let d = b.sub(a);
    if d.len() < 1e-6 {
        bail!("the two points are the same");
    }
    Ok(d.y.atan2(d.x).to_degrees())
}

pub fn contour_of(shape: &Shape, contour: usize) -> Option<&Path> {
    if contour == 0 { Some(&shape.outer) } else { shape.holes.get(contour - 1) }
}

/// Mirrors about the drawing Y axis, keeping the outline CCW and holes CW.
/// Signature of a stored ply shape scaled by `k`, in the form `Signature::of`
/// gives for the raw import (stored shapes may be mirrored).
fn rescaled_signature(stored: &Shape, k: f64) -> Signature {
    let t = Affine::scale(k, k);
    let tol = 0.01;
    let scaled = Shape {
        outer: stored.outer.transformed(&t, tol),
        holes: stored.holes.iter().map(|h| h.transformed(&t, tol)).collect(),
        ..stored.clone()
    };
    Signature::of(&if stored.mirrored_on_import { mirror_shape(&scaled) } else { scaled })
}

fn step_shape(file: &FsPath, flat: &Flat, name: String) -> Shape {
    Shape { name, source_file: file.to_path_buf(), outer: flat.outer.clone(), holes: flat.holes.clone(), marks: Vec::new(), layer_ref_deg: None, mirrored_on_import: false }
}

pub fn mirror_shape(s: &Shape) -> Shape {
    let m = Affine::mirror_x();
    let tol = 0.01;
    let fix = |p: &Path, want_ccw: bool| {
        let t = p.transformed(&m, tol);
        let ccw = signed_area(&t.flatten(tol, FlattenMode::Inscribed)) > 0.0;
        if ccw == want_ccw { t } else { t.reversed() }
    };
    Shape {
        name: s.name.clone(),
        source_file: s.source_file.clone(),
        outer: fix(&s.outer, true),
        holes: s.holes.iter().map(|h| fix(h, false)).collect(),
        marks: s.marks.iter().map(|k| k.transformed(&m, tol)).collect(),
        layer_ref_deg: s.layer_ref_deg.map(|d| norm_axis(-d)),
        mirrored_on_import: !s.mirrored_on_import,
    }
}

fn abs_parent(path: &FsPath) -> PathBuf {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(FsPath::new("."));
    canon(parent)
}

/// Canonical path when it exists, otherwise an absolute, lexically cleaned one.
pub fn canon(p: &FsPath) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(p) {
        return c;
    }
    let abs = if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().map(|d| d.join(p)).unwrap_or_else(|_| p.to_path_buf()) };
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// `path` relative to directory `base` (both absolute); unchanged when they
/// share no directory (e.g. another drive, or only `/`).
pub fn relative_to(path: &FsPath, base: &FsPath) -> PathBuf {
    let pc: Vec<Component> = path.components().collect();
    let bc: Vec<Component> = base.components().collect();
    let common = pc.iter().zip(&bc).take_while(|(a, b)| a == b).count();
    // Sharing only the root (or drive) means unrelated places: stay absolute.
    if !pc[..common].iter().any(|c| matches!(c, Component::Normal(_))) {
        return path.to_path_buf();
    }
    let mut out = PathBuf::new();
    for _ in common..bc.len() {
        out.push("..");
    }
    for c in &pc[common..] {
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_normalisation() {
        assert_eq!(norm_axis(0.0), 0.0);
        assert_eq!(norm_axis(180.0), 0.0);
        assert_eq!(norm_axis(135.0), -45.0);
        assert_eq!(norm_axis(-90.0), 90.0);
        assert_eq!(norm_axis(90.0), 90.0);
        assert_eq!(norm_axis(270.0), 90.0);
        assert_eq!(norm_axis(-45.0000000001), -45.0);
    }

    #[test]
    fn relative_paths() {
        let r = relative_to(FsPath::new("/a/b/c/x.dxf"), FsPath::new("/a/b/d"));
        assert_eq!(r, PathBuf::from("../c/x.dxf"));
        assert_eq!(relative_to(FsPath::new("/a/x.dxf"), FsPath::new("/a")), PathBuf::from("x.dxf"));
        assert_eq!(relative_to(FsPath::new("/Users/x.dxf"), FsPath::new("/tmp/p")), PathBuf::from("/Users/x.dxf"));
    }
}
