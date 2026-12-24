//! PlyRoll desktop app. The project lives here in Rust; the web UI calls the
//! commands below and redraws from the returned view after every change.
//!
//! Nesting runs on its own thread and reports through window events
//! (`nest-progress`, `nest-done`). The last result of each material is kept
//! next to the project, not inside it, so undo never throws a long nest away;
//! results are written into the project file on save.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use plyroll_core::edit::{Edit, EditSnapshot};
use plyroll_core::job::{load_materials, save_materials};
use plyroll_core::model::{Material, Variant};
use plyroll_core::project::{ImportReport, ImportSettings, JobSettings, NestResult, Project, RefPick, SourceFile};
use plyroll_core::report::{JobNest, OutputOptions, ReportMeta, RunInfo, now_utc, today_utc, write_job};
use plyroll_core::rolls::{Roll, RollInfo, Usage, load_rolls, result_key, save_rolls};
use plyroll_core::step::{Model, ModelView, Refusal};
use plyroll_core::view::{FlatView, LayoutShapes, ModelPly, PlacementView, PlyView, ResultView, flat_view, layout_shapes, model_plies, placement_views, project_view, result_view};
use plyroll_core::kits::LayoutSection;
use plyroll_core::layup::{BookNest, LayupState, Step};
use plyroll_core::materials::Slot;
use plyroll_nest::{NestOptions, Progress, nest_after_locked, nest_job};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

const UNDO_LIMIT: usize = 200;
/// How often the running nest sends its current layout to the window.
const LIVE_EVERY: Duration = Duration::from_millis(400);
/// Run ids, unique for the app's lifetime (New / Open replace the state).
static RUN_SEQ: AtomicU64 = AtomicU64::new(0);

struct Run {
    id: u64,
    cancel: Arc<AtomicBool>,
}

/// The last nest of one material.
struct Nested {
    result: NestResult,
    /// Its hand edits, apart from the project's undo; cleared by a new nest.
    undo: Vec<EditSnapshot>,
    redo: Vec<EditSnapshot>,
}

impl Nested {
    fn new(result: NestResult) -> Self {
        Nested { result, undo: Vec::new(), redo: Vec::new() }
    }

    fn material(&self) -> &str {
        &self.result.layout.material.name
    }
}

struct AppState {
    /// Holds no results here; see `nests`.
    project: Project,
    nests: Vec<Nested>,
    path: Option<PathBuf>,
    dirty: bool,
    undo: Vec<Project>,
    redo: Vec<Project>,
    run: Option<Run>,
}

impl AppState {
    fn with(mut project: Project, path: Option<PathBuf>) -> Self {
        let nests = project.take_results().into_iter().map(Nested::new).collect();
        AppState { project, nests, path, dirty: false, undo: Vec::new(), redo: Vec::new(), run: None }
    }

    fn fresh() -> Self {
        Self::with(Project::new("Untitled"), None)
    }

    /// Runs a change as one undo step. Nothing is recorded when it fails.
    fn change<T>(&mut self, f: impl FnOnce(&mut Project) -> anyhow::Result<T>) -> anyhow::Result<T> {
        let before = self.project.clone();
        match f(&mut self.project) {
            Ok(v) => {
                // A no-op (e.g. re-importing an unchanged DXF) must not eat the redo stack.
                if same(&before, &self.project) {
                    return Ok(v);
                }
                self.undo.push(before);
                if self.undo.len() > UNDO_LIMIT {
                    self.undo.remove(0);
                }
                self.redo.clear();
                self.dirty = true;
                Ok(v)
            }
            Err(e) => {
                self.project = before;
                Err(e)
            }
        }
    }

    /// Which of `nests` is shown for each material, in the project's order
    /// (one entry when no material is chosen yet).
    fn shown(&self) -> Vec<Option<usize>> {
        self.project.match_results(&self.nests.iter().map(Nested::material).collect::<Vec<_>>())
    }

    /// Index in `nests` of the nest shown for a material.
    fn nest_of(&self, material: &str) -> CmdResult<usize> {
        let slot = self.project.slots().iter().position(|s| s.material.name == material).ok_or_else(|| format!("{material} is not a material of this project"))?;
        self.shown()[slot].ok_or_else(|| "nothing nested yet".to_string())
    }

    /// A nest that is current, for booking or export.
    fn current(&self, material: &str, what: &str) -> CmdResult<&NestResult> {
        let on = if self.project.multi() { format!(" on {material}") } else { String::new() };
        let r = &self.nests[self.nest_of(material).map_err(|e| format!("{e}{on}"))?].result;
        let f = self.project.check_result(r);
        if !f.fresh {
            return Err(format!("the nest{on} is out of date ({}). Nest again before {what}.", f.reason.unwrap_or_default()));
        }
        Ok(r)
    }

    /// Stops a running nest; its result is then dropped.
    fn cancel_run(&mut self) {
        if let Some(r) = self.run.take() {
            r.cancel.store(true, Ordering::SeqCst);
        }
    }
}

/// 3D models in memory, by file; read again when the file has changed.
#[derive(Default)]
struct Models(HashMap<PathBuf, (Option<SystemTime>, Arc<Model>)>);

fn model(models: &SharedModels, path: &str) -> CmdResult<Arc<Model>> {
    let path = plyroll_core::project::canon(Path::new(path));
    let time = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    if let Some((t, m)) = models.lock().unwrap().0.get(&path)
        && *t == time
    {
        return Ok(m.clone());
    }
    // Read without the lock: a large file takes a while.
    let m = Arc::new(Model::load(&path).map_err(err)?);
    models.lock().unwrap().0.insert(path, (time, m.clone()));
    Ok(m)
}

fn same(a: &Project, b: &Project) -> bool {
    matches!((serde_json::to_value(a), serde_json::to_value(b)), (Ok(x), Ok(y)) if x == y)
}

/// The material library, a TOML file in the app's config folder (the same
/// format the CLI reads with `--materials`).
struct Library {
    path: PathBuf,
    materials: Vec<Material>,
    /// The file exists but could not be read; saving is refused so it is not overwritten.
    error: Option<String>,
}

impl Library {
    fn load(path: PathBuf) -> Self {
        if !path.exists() {
            return Library { path, materials: Vec::new(), error: None };
        }
        match load_materials(&path) {
            Ok(materials) => Library { path, materials, error: None },
            Err(e) => Library { path, materials: Vec::new(), error: Some(format!("{e:#}")) },
        }
    }

    fn save(&self, materials: Vec<Material>) -> anyhow::Result<Vec<Material>> {
        if let Some(e) = &self.error {
            anyhow::bail!("the material library could not be read, so it is not overwritten. Fix or remove {}.\n{e}", self.path.display());
        }
        save_materials(&self.path, &materials)?;
        Ok(materials)
    }
}

#[derive(Serialize)]
struct LibraryView {
    path: String,
    materials: Vec<Material>,
    error: Option<String>,
}

fn library_view(lib: &Library) -> LibraryView {
    LibraryView { path: lib.path.display().to_string(), materials: lib.materials.clone(), error: lib.error.clone() }
}

/// The roll inventory, `rolls.toml` next to the material library.
struct Inventory {
    path: PathBuf,
    rolls: Vec<Roll>,
    /// The file exists but could not be read; saving is refused so it is not overwritten.
    error: Option<String>,
}

impl Inventory {
    fn load(path: PathBuf) -> Self {
        if !path.exists() {
            return Inventory { path, rolls: Vec::new(), error: None };
        }
        match load_rolls(&path) {
            Ok(rolls) => Inventory { path, rolls, error: None },
            Err(e) => Inventory { path, rolls: Vec::new(), error: Some(format!("{e:#}")) },
        }
    }

    /// Saves a changed list; the inventory is only replaced when the file was written.
    fn save(&mut self, rolls: Vec<Roll>) -> anyhow::Result<()> {
        if let Some(e) = &self.error {
            anyhow::bail!("the roll inventory could not be read, so it is not overwritten. Fix or remove {}.\n{e}", self.path.display());
        }
        save_rolls(&self.path, &rolls)?;
        self.rolls = rolls;
        Ok(())
    }

    fn find(&self, id: &str) -> Option<&Roll> {
        self.rolls.iter().find(|r| r.id == id)
    }
}

#[derive(Serialize)]
struct RollsView {
    path: String,
    rolls: Vec<Roll>,
    error: Option<String>,
    /// Today, YYYY-MM-DD, for expiry.
    today: String,
}

fn rolls_view(inv: &Inventory) -> RollsView {
    RollsView { path: inv.path.display().to_string(), rolls: inv.rolls.clone(), error: inv.error.clone(), today: today_utc() }
}

#[derive(Serialize)]
struct Readiness {
    ok: bool,
    message: String,
}

/// One material of the project and its last nest.
#[derive(Serialize)]
struct NestView {
    material: Option<Material>,
    /// Id of the roll it is cut from.
    roll: Option<String>,
    /// Pieces to cut, all sets (0 when it cannot be nested yet).
    plies: u32,
    /// Has angles to cut. A material without any is left out of the export.
    used: bool,
    /// Can nesting start (its plies ready and a material chosen)?
    ready: Readiness,
    result: Option<ResultView>,
    can_undo_edit: bool,
    can_redo_edit: bool,
}

#[derive(Serialize)]
struct AppView {
    name: String,
    path: Option<String>,
    dirty: bool,
    can_undo: bool,
    can_redo: bool,
    plies: Vec<PlyView>,
    ready: Readiness,
    job: JobSettings,
    import: ImportSettings,
    /// The project's materials with their nests; one entry without a material
    /// when none is chosen yet.
    nests: Vec<NestView>,
    /// Id of the nest that is running, if any.
    running: Option<u64>,
    /// Angles wider than the roll that have no split yet.
    too_wide: usize,
    /// Layup order of every kit, checked against the quantities.
    layups: Vec<LayupState>,
    /// STEP files the plies come from.
    models: Vec<String>,
}

/// Picked faces laid flat, or why they cannot be.
#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum Pattern {
    Flat(FlatView),
    Refused(Refusal),
}

#[derive(Serialize)]
struct ImportResult {
    view: AppView,
    report: ImportReport,
}

type Shared<'a> = State<'a, Mutex<AppState>>;
type SharedLib<'a> = State<'a, Mutex<Library>>;
type SharedInv<'a> = State<'a, Mutex<Inventory>>;
type SharedModels<'a> = State<'a, Mutex<Models>>;
type CmdResult<T> = Result<T, String>;

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

fn total(plies: &[plyroll_core::model::PlyShape]) -> u32 {
    plies.iter().flat_map(|p| p.variants.iter().map(|v| v.qty)).sum()
}

fn nest_views(st: &AppState) -> Vec<NestView> {
    let p = &st.project;
    let shown = st.shown();
    let used = p.cut_keys();
    let one = |slot: Option<&Slot>, shown: Option<usize>| {
        let key = slot.and_then(|s| s.key.map(str::to_string));
        let input = match slot {
            Some(s) => p.nest_input_on(&s.material.name),
            None => p.nest_input(None),
        };
        let (plies, ready) = match input {
            Ok(input) => {
                let n = total(&input.plies);
                let whole: u32 = p.plies.iter().flat_map(|x| &x.variants).filter(|v| v.material == key).map(|v| v.qty).sum::<u32>() * p.job.sets.max(1);
                let before = if n != whole { format!(" ({whole} before splitting)") } else { String::new() };
                (n, Readiness { ok: true, message: format!("{n} plies on {}{before}", input.material.name) })
            }
            Err(e) => (0, Readiness { ok: false, message: format!("{e:#}") }),
        };
        let nest = shown.map(|i| &st.nests[i]);
        NestView {
            material: slot.map(|s| s.material.clone()),
            roll: slot.and_then(|s| s.roll.map(str::to_string)),
            plies,
            used: used.contains(&key),
            ready,
            result: nest.map(|n| result_view(p, &n.result)),
            can_undo_edit: nest.is_some_and(|n| !n.undo.is_empty()),
            can_redo_edit: nest.is_some_and(|n| !n.redo.is_empty()),
        }
    };
    let slots = p.slots();
    if slots.is_empty() {
        return vec![one(None, shown[0])];
    }
    slots.iter().zip(shown).map(|(s, i)| one(Some(s), i)).collect()
}

fn view(st: &AppState, window: &WebviewWindow) -> AppView {
    let ready = match st.project.to_plies() {
        Ok((plies, warnings)) => {
            let mut message = format!("{} plies from {} shapes ready to nest", total(&plies), plies.len());
            if !warnings.is_empty() {
                message.push_str(&format!(" ({} without quantities left out)", warnings.len()));
            }
            Readiness { ok: true, message }
        }
        Err(e) => Readiness { ok: false, message: format!("{e:#}") },
    };
    let plies = project_view(&st.project);
    let file = st.path.as_ref().and_then(|p| p.file_name()).map(|f| f.to_string_lossy().into_owned());
    let title = format!("{}{} — PlyRoll", if st.dirty { "• " } else { "" }, file.as_deref().unwrap_or("Untitled"));
    let _ = window.set_title(&title);
    AppView {
        name: st.project.name.clone(),
        path: st.path.as_ref().map(|p| p.display().to_string()),
        dirty: st.dirty,
        can_undo: !st.undo.is_empty(),
        can_redo: !st.redo.is_empty(),
        too_wide: plyroll_core::view::too_wide_count(&plies),
        plies,
        ready,
        job: st.project.job.clone(),
        import: st.project.import.clone(),
        nests: nest_views(st),
        running: st.run.as_ref().map(|r| r.id),
        layups: st.project.layup_states(),
        models: {
            let mut files: Vec<String> = st.project.plies.iter().filter(|p| p.step.is_some()).map(|p| p.shape.source_file.display().to_string()).collect();
            files.sort();
            files.dedup();
            files
        },
    }
}

/// Applies an undoable change and returns the new view.
fn edit<T>(state: &Shared, window: &WebviewWindow, f: impl FnOnce(&mut Project) -> anyhow::Result<T>) -> CmdResult<AppView> {
    let mut st = state.lock().unwrap();
    st.change(f).map_err(err)?;
    Ok(view(&st, window))
}

#[tauri::command]
fn get_state(state: Shared, window: WebviewWindow) -> AppView {
    view(&state.lock().unwrap(), &window)
}

#[tauri::command]
fn new_project(state: Shared, window: WebviewWindow) -> AppView {
    let mut st = state.lock().unwrap();
    st.cancel_run();
    *st = AppState::fresh();
    view(&st, &window)
}

#[tauri::command]
fn open_project(path: String, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    let path = PathBuf::from(path);
    let project = Project::load(&path).map_err(err)?;
    let mut st = state.lock().unwrap();
    st.cancel_run();
    *st = AppState::with(project, Some(path));
    Ok(view(&st, &window))
}

/// Saves to `path`, or to the current file when `path` is empty.
#[tauri::command]
fn save_project(path: Option<String>, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    let mut st = state.lock().unwrap();
    let mut target = match path {
        Some(p) => PathBuf::from(p),
        None => st.path.clone().ok_or("choose where to save the project")?,
    };
    if target.extension().is_none() {
        target.set_extension(plyroll_core::project::EXTENSION);
    }
    if st.project.name == "Untitled" {
        if let Some(stem) = target.file_stem() {
            st.project.name = stem.to_string_lossy().into_owned();
        }
    }
    // The results travel in the file but stay out of the undo snapshots.
    let shown = st.shown();
    let results = shown.into_iter().flatten().map(|i| st.nests[i].result.clone()).collect();
    let mut file = st.project.clone();
    file.set_results(results);
    file.save(&target).map_err(err)?;
    st.path = Some(target);
    st.dirty = false;
    Ok(view(&st, &window))
}

#[tauri::command]
fn import_dxf(paths: Vec<String>, state: Shared, window: WebviewWindow) -> CmdResult<ImportResult> {
    let files: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let mut st = state.lock().unwrap();
    let report = st.change(|p| p.import_files(&files)).map_err(err)?;
    Ok(ImportResult { view: view(&st, &window), report })
}

#[tauri::command(async)]
fn reload_sources(state: Shared, window: WebviewWindow) -> CmdResult<ImportResult> {
    let mut st = state.lock().unwrap();
    let report = st.change(|p| p.reload()).map_err(err)?;
    Ok(ImportResult { view: view(&st, &window), report })
}

/// Changes units and tolerances and re-reads the DXFs with them (one undo step).
#[tauri::command(async)]
fn set_import(settings: ImportSettings, state: Shared, window: WebviewWindow) -> CmdResult<ImportResult> {
    let mut st = state.lock().unwrap();
    let report = st.change(|p| p.set_import(settings)).map_err(err)?;
    Ok(ImportResult { view: view(&st, &window), report })
}

/// The project's DXF and STEP files with the units each declares (reads the files).
#[tauri::command(async)]
fn import_sources(state: Shared) -> Vec<SourceFile> {
    let project = state.lock().unwrap().project.clone();
    project.sources()
}

/// Reads a STEP file for the 3D view. Nothing is added to the project.
#[tauri::command(async)]
fn open_model(path: String, models: SharedModels) -> CmdResult<ModelView> {
    Ok(model(&models, &path)?.view())
}

/// Lays picked faces flat to look at. `inside`: seen from the inner side of the first one.
#[tauri::command(async)]
fn flatten_faces(path: String, faces: Vec<usize>, inside: bool, state: Shared, models: SharedModels) -> CmdResult<Pattern> {
    let m = model(&models, &path)?;
    let tol = state.lock().unwrap().project.import.curve_tol;
    Ok(match m.flatten(&faces, inside, tol) {
        Ok(f) => Pattern::Flat(flat_view(&m, &faces, &f)),
        Err(r) => Pattern::Refused(r),
    })
}

/// Adds picked faces as a ply, or with `id` gives an existing ply their outline.
#[tauri::command(async)]
fn add_step_ply(path: String, faces: Vec<usize>, inside: bool, name: String, id: Option<u64>, state: Shared, models: SharedModels, window: WebviewWindow) -> CmdResult<AppView> {
    let m = model(&models, &path)?;
    edit(&state, &window, |p| {
        let f = m.flatten(&faces, inside, p.import.curve_tol)?;
        match id {
            Some(id) => p.repick_step_ply(id, &m, &f),
            None => p.add_step_ply(&m, &f, &name).map(|_| ()),
        }
    })
}

/// Where the project's plies lie on a model, with their 0°.
#[tauri::command(async)]
fn get_model_plies(path: String, state: Shared, models: SharedModels) -> CmdResult<Vec<ModelPly>> {
    let m = model(&models, &path)?;
    let project = state.lock().unwrap().project.clone();
    Ok(model_plies(&project, &m))
}

#[tauri::command]
fn set_reference(ids: Vec<u64>, pick: RefPick, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| p.set_reference(&ids, &pick))
}

#[tauri::command]
fn set_variants(ids: Vec<u64>, variants: Vec<Variant>, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| p.set_variants(&ids, &variants))
}

#[tauri::command]
fn set_split(id: u64, variant: usize, split: Option<plyroll_core::split::Split>, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| p.set_split(id, variant, split))
}

#[tauri::command]
fn auto_split(state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| match p.auto_split(None)? {
        0 => anyhow::bail!("no angle is wider than the roll"),
        _ => Ok(()),
    })
}

#[tauri::command]
fn set_cosmetic(ids: Vec<u64>, on: bool, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| p.set_cosmetic(&ids, on))
}

#[tauri::command]
fn set_mirrored(ids: Vec<u64>, on: bool, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| p.set_mirrored(&ids, on))
}

#[tauri::command]
fn rename_ply(id: u64, name: String, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| p.rename(id, &name))
}

#[tauri::command]
fn remove_plies(ids: Vec<u64>, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| {
        p.remove(&ids);
        Ok(())
    })
}

/// Adds a material to the project; the first one is what plies are cut from
/// unless their angle rows say otherwise.
#[tauri::command]
fn add_material(material: Material, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| p.add_material(material))
}

/// Puts a material in place of `name` (none: the first), with its plies.
#[tauri::command]
fn replace_material(name: Option<String>, material: Material, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| p.replace_material(name.as_deref(), material))
}

#[tauri::command]
fn remove_material(name: String, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| p.remove_material(&name))
}

/// Cuts every angle of these plies from a material of the project.
#[tauri::command]
fn set_ply_material(ids: Vec<u64>, name: String, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| p.set_ply_material(&ids, &name))
}

/// Saves the order and notes of one kit (`None` = plies without a kit).
#[tauri::command]
fn set_layup(kit: Option<String>, steps: Vec<Step>, notes: String, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| p.set_layup(&kit, steps, &notes))
}

#[tauri::command]
fn confirm_layup(kit: Option<String>, on: bool, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| p.confirm_layup(&kit, on))
}

#[tauri::command]
fn set_job(job: JobSettings, state: Shared, window: WebviewWindow) -> CmdResult<AppView> {
    edit(&state, &window, |p| p.set_job(job))
}

#[tauri::command]
fn undo(state: Shared, window: WebviewWindow) -> AppView {
    let mut st = state.lock().unwrap();
    if let Some(prev) = st.undo.pop() {
        let cur = std::mem::replace(&mut st.project, prev);
        st.redo.push(cur);
        st.dirty = true;
    }
    view(&st, &window)
}

#[tauri::command]
fn redo(state: Shared, window: WebviewWindow) -> AppView {
    let mut st = state.lock().unwrap();
    if let Some(next) = st.redo.pop() {
        let cur = std::mem::replace(&mut st.project, next);
        st.undo.push(cur);
        st.dirty = true;
    }
    view(&st, &window)
}

// ---- material library -------------------------------------------------------

#[tauri::command]
fn get_library(lib: SharedLib) -> LibraryView {
    library_view(&lib.lock().unwrap())
}

/// Adds or replaces a material. `original` is its name before an edit.
#[tauri::command]
fn save_material(original: Option<String>, material: Material, lib: SharedLib, inv: SharedInv) -> CmdResult<LibraryView> {
    let mut lib = lib.lock().unwrap();
    let mut list = lib.materials.clone();
    let name = material.name.trim().to_string();
    let material = Material { name: name.clone(), ..material };
    let pos = original.as_deref().and_then(|o| list.iter().position(|m| m.name == o));
    if list.iter().enumerate().any(|(i, m)| Some(i) != pos && m.name.eq_ignore_ascii_case(&name)) {
        return Err(format!("a material named '{name}' already exists"));
    }
    match pos {
        Some(i) => list[i] = material,
        None => list.push(material),
    }
    lib.materials = lib.save(list).map_err(err)?;
    // A renamed material keeps its rolls.
    if let Some(old) = original.filter(|o| *o != name) {
        let mut inv = inv.lock().unwrap();
        if inv.rolls.iter().any(|r| r.material == old) {
            let rolls = inv.rolls.iter().cloned().map(|r| if r.material == old { Roll { material: name.clone(), ..r } } else { r }).collect();
            if let Err(e) = inv.save(rolls) {
                return Err(format!("the material was renamed, but its rolls still name '{old}': {}", err(e)));
            }
        }
    }
    Ok(library_view(&lib))
}

#[tauri::command]
fn delete_material(name: String, lib: SharedLib) -> CmdResult<LibraryView> {
    let mut lib = lib.lock().unwrap();
    let list: Vec<Material> = lib.materials.iter().filter(|m| m.name != name).cloned().collect();
    lib.materials = lib.save(list).map_err(err)?;
    Ok(library_view(&lib))
}

/// Merges a TOML material file (CLI format) into the library; same names are replaced.
#[tauri::command]
fn import_materials(path: String, lib: SharedLib) -> CmdResult<LibraryView> {
    let incoming = load_materials(&PathBuf::from(path)).map_err(err)?;
    let mut lib = lib.lock().unwrap();
    let mut list = lib.materials.clone();
    for m in incoming {
        match list.iter().position(|x| x.name.eq_ignore_ascii_case(&m.name)) {
            Some(i) => list[i] = m,
            None => list.push(m),
        }
    }
    lib.materials = lib.save(list).map_err(err)?;
    Ok(library_view(&lib))
}

// ---- roll inventory ---------------------------------------------------------

#[tauri::command]
fn get_rolls(inv: SharedInv) -> RollsView {
    rolls_view(&inv.lock().unwrap())
}

/// Adds or replaces a roll. `original` is its id before an edit. Its usage
/// history is kept from the inventory, never taken from the UI.
#[tauri::command]
fn save_roll(original: Option<String>, roll: Roll, inv: SharedInv) -> CmdResult<RollsView> {
    let mut inv = inv.lock().unwrap();
    let mut list = inv.rolls.clone();
    let roll = Roll { id: roll.id.trim().to_string(), material: roll.material.trim().to_string(), batch: roll.batch.trim().to_string(), ..roll };
    let pos = original.as_deref().and_then(|o| list.iter().position(|r| r.id == o));
    if list.iter().enumerate().any(|(i, r)| Some(i) != pos && r.id.eq_ignore_ascii_case(&roll.id)) {
        return Err(format!("a roll with the id '{}' already exists", roll.id));
    }
    match pos {
        Some(i) => {
            let usage = std::mem::take(&mut list[i].usage);
            list[i] = Roll { usage, ..roll };
        }
        None => list.push(Roll { usage: Vec::new(), ..roll }),
    }
    inv.save(list).map_err(err)?;
    Ok(rolls_view(&inv))
}

#[tauri::command]
fn delete_roll(id: String, inv: SharedInv) -> CmdResult<RollsView> {
    let mut inv = inv.lock().unwrap();
    let list = inv.rolls.iter().filter(|r| r.id != id).cloned().collect();
    inv.save(list).map_err(err)?;
    Ok(rolls_view(&inv))
}

/// The roll picked for a material, checked against it.
fn job_roll<'a>(st: &AppState, inv: &'a Inventory, material: &str) -> CmdResult<Option<&'a Roll>> {
    let Some(id) = st.project.slot(material).and_then(|s| s.roll) else { return Ok(None) };
    let roll = inv.find(id).ok_or_else(|| format!("roll '{id}' is not in the inventory. Pick another roll, or none."))?;
    if roll.material != material {
        return Err(format!("roll '{id}' is {}, but the nest is on {material}. Pick a roll of {material}.", roll.material));
    }
    Ok(Some(roll))
}

fn job_name(st: &AppState) -> String {
    st.path.as_ref().and_then(|p| p.file_stem()).map_or_else(|| "Untitled".to_string(), |s| s.to_string_lossy().into_owned())
}

/// Takes the used length of a material's current nest off its roll.
#[tauri::command]
fn book_roll(material: String, state: Shared, inv: SharedInv) -> CmdResult<RollsView> {
    let st = state.lock().unwrap();
    let r = st.current(&material, "booking it")?;
    if !r.summary.verification.ok {
        return Err("the nest failed verification, so it cannot be cut or booked".into());
    }
    let mut inv = inv.lock().unwrap();
    let roll = job_roll(&st, &inv, &r.layout.material.name)?.ok_or("pick the roll the job is cut from first")?;
    let id = roll.id.clone();
    let usage = Usage { job: job_name(&st), date: now_utc(), length_m: r.layout.used_length / 1000.0, result: result_key(&r.fingerprint, r.run.seed) };
    let mut list = inv.rolls.clone();
    plyroll_core::rolls::book(&mut list, &id, usage).map_err(err)?;
    inv.save(list).map_err(err)?;
    Ok(rolls_view(&inv))
}

/// Takes the current nest's booking back onto its roll.
#[tauri::command]
fn unbook_roll(material: String, state: Shared, inv: SharedInv) -> CmdResult<RollsView> {
    let st = state.lock().unwrap();
    let r = &st.nests[st.nest_of(&material)?].result;
    let key = result_key(&r.fingerprint, r.run.seed);
    let mut inv = inv.lock().unwrap();
    let id = inv.rolls.iter().find(|x| x.booking(&key).is_some()).map(|x| x.id.clone()).ok_or("this nest is not booked on any roll")?;
    let mut list = inv.rolls.clone();
    plyroll_core::rolls::unbook(&mut list, &id, &key).map_err(err)?;
    inv.save(list).map_err(err)?;
    Ok(rolls_view(&inv))
}

// ---- editing the result by hand ---------------------------------------------

/// Can the nest of a material be edited? It must be current, not being
/// replaced by a running nest, and not booked (the booking holds its length).
fn editable<'a>(st: &'a mut AppState, inv: &Inventory, material: &str) -> CmdResult<&'a mut Nested> {
    if st.run.is_some() {
        return Err("a nest is running; wait for it or stop it first".into());
    }
    let r = st.current(material, "editing it")?;
    let key = result_key(&r.fingerprint, r.run.seed);
    if let Some(roll) = inv.rolls.iter().find(|x| x.booking(&key).is_some()) {
        return Err(format!("this nest is booked on roll '{}'. Take the booking back before changing the layout.", roll.id));
    }
    let i = st.nest_of(material)?;
    Ok(&mut st.nests[i])
}

/// Moves, turns or locks plies of a material's current nest (one edit undo step).
#[tauri::command]
fn edit_result(material: String, edit: Edit, state: Shared, inv: SharedInv, window: WebviewWindow) -> CmdResult<AppView> {
    let mut st = state.lock().unwrap();
    let inv = inv.lock().unwrap();
    let n = editable(&mut st, &inv, &material)?;
    let before = n.result.snapshot();
    n.result.edit(&edit).map_err(err)?;
    if n.result.snapshot() != before {
        n.undo.push(before);
        if n.undo.len() > UNDO_LIMIT {
            n.undo.remove(0);
        }
        n.redo.clear();
        st.dirty = true;
    }
    Ok(view(&st, &window))
}

#[tauri::command]
fn undo_edit(material: String, redo: bool, state: Shared, inv: SharedInv, window: WebviewWindow) -> CmdResult<AppView> {
    let mut st = state.lock().unwrap();
    let inv = inv.lock().unwrap();
    let n = editable(&mut st, &inv, &material)?;
    let (from, to) = if redo { (&mut n.redo, &mut n.undo) } else { (&mut n.undo, &mut n.redo) };
    if let Some(snap) = from.pop() {
        to.push(n.result.snapshot());
        n.result.restore(snap);
        st.dirty = true;
    }
    Ok(view(&st, &window))
}

// ---- nesting ----------------------------------------------------------------

#[derive(Clone, Serialize)]
struct NestStarted {
    run: u64,
    time_s: u64,
    shapes: LayoutShapes,
}

#[derive(Clone, Serialize)]
struct NestProgress {
    run: u64,
    phase: &'static str,
    length: f64,
    density: f64,
    elapsed: f64,
    placements: Option<Vec<PlacementView>>,
    /// Kit sections of the live layout (kit by kit only).
    sections: Option<Vec<LayoutSection>>,
    /// Kit being nested (kit by kit only).
    section: Option<SectionView>,
}

#[derive(Clone, Serialize)]
struct SectionView {
    index: usize,
    count: usize,
    kit: Option<String>,
}

#[derive(Clone, Serialize)]
struct NestDone {
    run: u64,
    error: Option<String>,
    stopped: bool,
}

/// Nests the plies of one material. With `keep_locked`, the locked plies of
/// its current nest stay where they are and the rest goes on the roll after them.
#[tauri::command]
fn start_nest(material: String, keep_locked: bool, app: AppHandle, state: Shared) -> CmdResult<NestStarted> {
    let mut st = state.lock().unwrap();
    if st.run.is_some() {
        return Err("a nest is already running".into());
    }
    let input = st.project.nest_input_on(&material).map_err(err)?;
    let keep = if keep_locked {
        let r = &st.nests[st.nest_of(&material)?].result;
        if !st.project.check_result(r).fresh {
            return Err("the nest is out of date, so its locked plies cannot be kept. Nest everything again.".into());
        }
        if r.locked.is_empty() {
            return Err("no ply is locked".into());
        }
        if !r.layout.sections.is_empty() {
            return Err("re-nesting after locked plies works on mixed layouts only, and this nest is kit by kit; nest everything again instead".into());
        }
        Some((r.layout.clone(), r.locked.clone(), r.run.edits))
    } else {
        None
    };
    // Fail fast (e.g. a ply wider than the roll) before starting the thread.
    plyroll_nest::build_groups(&input.plies, &input.material).map_err(err)?;
    let id = RUN_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let cancel = Arc::new(AtomicBool::new(false));
    st.run = Some(Run { id, cancel: cancel.clone() });
    let time_s = st.project.job.time_s;
    let started = NestStarted { run: id, time_s, shapes: layout_shapes(&input.plies, &input.material) };
    drop(st);

    std::thread::spawn(move || {
        // Seeds stay below 2^53 so they survive JSON in the web view exactly.
        let seed = now_nanos() & ((1 << 53) - 1);
        let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(1).max(1);
        let opts = NestOptions { time: Duration::from_secs(time_s), seed: Some(seed), workers, live_layout: Some(LIVE_EVERY), ..NestOptions::default() };
        let start = Instant::now();
        let mut best = f64::INFINITY;
        let mut section = usize::MAX;
        let mut last_emit: Option<Instant> = None;
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut report = |p: &Progress| {
                    // Kit by kit, the length restarts with every kit.
                    if let Some(s) = &p.section
                        && s.index != section
                    {
                        section = s.index;
                        best = f64::INFINITY;
                    }
                    let improved = p.length < best - 1e-6;
                    best = best.min(p.length);
                    let due = last_emit.is_none_or(|t| t.elapsed() >= Duration::from_millis(150));
                    if p.layout.is_some() || (improved && due) {
                        last_emit = Some(Instant::now());
                        let placements = p.layout.as_ref().map(|l| placement_views(&input.plies, l));
                        let sections = p.layout.as_ref().filter(|l| !l.sections.is_empty()).map(|l| l.sections.clone());
                        let section = p.section.as_ref().map(|s| SectionView { index: s.index, count: s.count, kit: s.kit.clone() });
                        let _ = app.emit(
                            "nest-progress",
                            NestProgress {
                                run: id,
                                phase: p.phase,
                                length: best,
                                density: p.density,
                                elapsed: p.elapsed.as_secs_f64(),
                                placements,
                                sections,
                                section,
                            },
                        );
                    }
                };
            match &keep {
                Some((layout, locked, _)) => nest_after_locked(&input.plies, layout, locked, &opts, &mut report, cancel.clone()),
                None => nest_job(&input.plies, &input.material, input.grouping, &opts, &mut report, cancel.clone()),
            }
        }));
        let stopped = cancel.load(Ordering::SeqCst);
        let state = app.state::<Mutex<AppState>>();
        let mut st = state.lock().unwrap();
        if st.run.as_ref().map(|r| r.id) != Some(id) {
            return; // superseded by New / Open
        }
        st.run = None;
        let error = match outcome {
            Ok(Ok(layout)) => {
                let (edits, kept) = keep.as_ref().map_or((0, 0), |(_, l, e)| (*e, l.len()));
                let run = RunInfo { seed, solve_seconds: start.elapsed().as_secs_f64(), stopped, edits, kept: kept as u32 };
                let mut result = NestResult::new(input, layout, run);
                // The kept plies come first and stay locked.
                result.locked = (0..kept).collect();
                // It takes the place of the last nest on this material, and of
                // those on materials the project no longer has.
                let st = &mut *st;
                let project = &st.project;
                let name = result.layout.material.name.clone();
                st.nests.retain(|n| n.material() != name && project.slot(n.material()).is_some());
                st.nests.push(Nested::new(result));
                st.dirty = true;
                None
            }
            Ok(Err(e)) => Some(format!("{e:#}")),
            Err(panic) => {
                let msg = panic.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| panic.downcast_ref::<String>().cloned());
                Some(format!("the solver crashed: {}", msg.unwrap_or_else(|| "unknown error".into())))
            }
        };
        drop(st);
        let _ = app.emit("nest-done", NestDone { run: id, error, stopped });
    });
    Ok(started)
}

#[tauri::command]
fn stop_nest(state: Shared) {
    if let Some(r) = &state.lock().unwrap().run {
        r.cancel.store(true, Ordering::SeqCst);
    }
}

/// Writes the cut files of the current nests of every material into `dir`.
#[tauri::command]
fn export_result(dir: String, state: Shared, inv: SharedInv) -> CmdResult<Vec<String>> {
    let st = state.lock().unwrap();
    let job = &st.project.job;
    if job.material.is_none() {
        return Err("choose a material for this project first".into());
    }
    // Everything is checked before anything is written.
    let names: Vec<String> = st.project.cut_keys().iter().map(|k| st.project.material_name(k).to_string()).collect();
    if names.is_empty() {
        return Err("no plies with quantities in the project".into());
    }
    let results = names.iter().map(|n| st.current(n, "exporting")).collect::<CmdResult<Vec<_>>>()?;
    for r in &results {
        if !r.summary.verification.ok {
            let on = if results.len() > 1 { format!(" on {}", r.layout.material.name) } else { String::new() };
            return Err(format!("the nest{on} failed verification, so no cut files are written:\n{}", r.summary.verification.issues.join("\n")));
        }
    }
    let inv = inv.lock().unwrap();
    // One date for all, so the reports and the plybook can be matched.
    let meta = ReportMeta::new(job_name(&st));
    let nests = results
        .iter()
        .map(|r| {
            let roll = job_roll(&st, &inv, &r.layout.material.name)?.map(|x| RollInfo::of(x, &result_key(&r.fingerprint, r.run.seed), &today_utc()));
            Ok(JobNest { plies: &r.plies, layout: &r.layout, summary: &r.summary, run: &r.run, warnings: &r.warnings, meta: meta.clone().with_roll(roll) })
        })
        .collect::<CmdResult<Vec<_>>>()?;
    let plybook = if job.plybook { Some(st.project.plybook(&results.iter().map(|r| BookNest::from(*r)).collect::<Vec<_>>()).map_err(err)?) } else { None };
    let opts = OutputOptions { templates: job.templates, ply_drawings: job.ply_drawings, plybook };
    let files = write_job(&PathBuf::from(dir), &nests, &opts).map_err(err)?;
    Ok(files.iter().map(|p| p.display().to_string()).collect())
}

fn now_nanos() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64)
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            app.manage(Mutex::new(AppState::fresh()));
            app.manage(Mutex::new(Models::default()));
            let lib_path = app.path().app_config_dir().map(|d| d.join("materials.toml")).unwrap_or_else(|_| PathBuf::from("materials.toml"));
            let rolls_path = lib_path.with_file_name("rolls.toml");
            app.manage(Mutex::new(Library::load(lib_path)));
            app.manage(Mutex::new(Inventory::load(rolls_path)));
            // `plyroll-app path/to/project.plyroll` opens it on start.
            if let Some(arg) = std::env::args().nth(1).filter(|a| a.ends_with(".plyroll")) {
                let path = PathBuf::from(&arg);
                match Project::load(&path) {
                    Ok(project) => {
                        let st = app.state::<Mutex<AppState>>();
                        *st.lock().unwrap() = AppState::with(project, Some(path));
                    }
                    Err(e) => eprintln!("cannot open {arg}: {e:#}"),
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            new_project,
            open_project,
            save_project,
            import_dxf,
            reload_sources,
            set_import,
            import_sources,
            open_model,
            flatten_faces,
            add_step_ply,
            get_model_plies,
            set_reference,
            set_variants,
            set_split,
            auto_split,
            set_cosmetic,
            set_mirrored,
            rename_ply,
            remove_plies,
            add_material,
            replace_material,
            remove_material,
            set_ply_material,
            set_layup,
            confirm_layup,
            set_job,
            undo,
            redo,
            get_library,
            save_material,
            delete_material,
            import_materials,
            get_rolls,
            save_roll,
            delete_roll,
            book_roll,
            unbook_roll,
            edit_result,
            undo_edit,
            start_nest,
            stop_nest,
            export_result,
        ])
        .run(tauri::generate_context!())
        .expect("error while running PlyRoll");
}
