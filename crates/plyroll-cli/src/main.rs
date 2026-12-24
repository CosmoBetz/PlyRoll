//! `plyroll` command-line tool.

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use plyroll_core::drawings::{Files, PlyDrawings, Turn};
use plyroll_core::export;
use plyroll_core::geom::{BBox, FlattenMode};
use plyroll_core::import::{ImportOptions, UnitsOverride, import_dxf};
use plyroll_core::job::{load_job, load_materials, read_job_csv};
use plyroll_core::model::{Layout, Material, PlyShape};
use plyroll_core::project::{self, Project};
use plyroll_core::report::{JobNest, OutputOptions, ReportMeta, RunInfo, summarize, today_utc, write_job};
use plyroll_core::rolls::{RollInfo, load_rolls, result_key};
use plyroll_core::template::Paper;
use plyroll_core::kits::{self, Grouping};
use plyroll_core::layup::{self, BookNest, LayupStatus};
use plyroll_nest::{NestOptions, nest_job};

#[derive(Parser)]
#[command(name = "plyroll", version, about = "Nest prepreg plies on a roll, keeping every ply's fibre direction.")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum UnitsArg {
    Auto,
    Mm,
    Cm,
    M,
    Inch,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum GroupingArg {
    Global,
    ByKit,
}

impl From<GroupingArg> for Grouping {
    fn from(g: GroupingArg) -> Self {
        match g {
            GroupingArg::Global => Grouping::Global,
            GroupingArg::ByKit => Grouping::ByKit,
        }
    }
}

impl From<UnitsArg> for UnitsOverride {
    fn from(u: UnitsArg) -> Self {
        match u {
            UnitsArg::Auto => UnitsOverride::Auto,
            UnitsArg::Mm => UnitsOverride::Mm,
            UnitsArg::Cm => UnitsOverride::Cm,
            UnitsArg::M => UnitsOverride::M,
            UnitsArg::Inch => UnitsOverride::Inch,
        }
    }
}

#[derive(clap::Args, Clone)]
struct ImportArgs {
    /// Units of the DXF files (auto reads $INSUNITS, falls back to mm).
    #[arg(long, value_enum, default_value_t = UnitsArg::Auto)]
    units: UnitsArg,
    /// Endpoints closer than this are joined, mm.
    #[arg(long, default_value_t = 0.01)]
    join_tol: f64,
    /// Gaps up to this size are bridged with a warning, mm.
    #[arg(long, default_value_t = 0.1)]
    gap_tol: f64,
}

impl ImportArgs {
    fn options(&self) -> ImportOptions {
        ImportOptions { units: self.units.into(), join_tol: self.join_tol, gap_tol: self.gap_tol, ..ImportOptions::default() }
    }
}

#[derive(clap::Args, Clone)]
struct JobArgs {
    /// Job CSV (columns: file, ref, variants, cosmetic, mirror, kit, name) or a .plyroll project.
    job: PathBuf,
    /// Material library (TOML). Default: materials.toml next to the job file.
    #[arg(long)]
    materials: Option<PathBuf>,
    /// Material name from the library. Optional for a .plyroll project that
    /// already has a material; not for a project with several, which are all nested.
    #[arg(long, short)]
    material: Option<String>,
    /// Output folder.
    #[arg(long, short, default_value = "out")]
    out: PathBuf,
    /// Split plies that are wider than the roll into pieces, along the fibre,
    /// at every angle that needs it. Splits saved in a project are kept.
    #[arg(long)]
    auto_split: bool,
    #[command(flatten)]
    import: ImportArgs,
}

/// Options shared by `nest` and `export` for the extra outputs.
#[derive(clap::Args, Clone)]
struct OutArgs {
    /// Also write templates.pdf: the layout at true size, tiled over pages.
    /// a4, a3, letter, or roll:<width mm> for a plotter roll. Default: the project's setting.
    #[arg(long, value_parser = parse_paper)]
    templates: Option<Paper>,
    /// Also write a DXF of every ply at every angle, for the plybook: as-cut
    /// (turned so the fibre runs along x) or as-drawn (as in the CAD drawing).
    /// off writes none. Default: the project's setting.
    #[arg(long, value_enum)]
    ply_drawings: Option<DrawingsArg>,
    /// Ply drawings as one file per ply in ply-drawings/ (per-ply) or all in
    /// ply-drawings.dxf (one-file). Default: the project's setting, else per-ply.
    #[arg(long, value_enum)]
    ply_drawing_files: Option<DrawingFilesArg>,
    /// Also write plybook.pdf: layup sheets with cut numbers and a drawing of
    /// every ply in layup order. Needs a .plyroll project with a confirmed
    /// layup order for every kit. --plybook false leaves it out. Default: the
    /// project's setting.
    #[arg(long, num_args = 0..=1, default_missing_value = "true", value_name = "BOOL")]
    plybook: Option<bool>,
    /// Roll from the inventory to cut from (its id); its batch goes on the
    /// report and labels. With several materials, give it once for each roll.
    /// Default: the project's rolls.
    #[arg(long)]
    roll: Vec<String>,
    /// Roll inventory (TOML). Default: rolls.toml next to the job file.
    #[arg(long)]
    rolls: Option<PathBuf>,
}

#[derive(Clone, Copy, ValueEnum)]
enum DrawingsArg {
    AsCut,
    AsDrawn,
    Off,
}

#[derive(Clone, Copy, ValueEnum)]
enum DrawingFilesArg {
    PerPly,
    OneFile,
}

/// Ply drawings from the command line over the project's setting. Asking for
/// a file layout alone turns them on (as the project has them, else as cut).
fn ply_drawings(extra: &OutArgs, saved: Option<&project::JobSettings>) -> Option<PlyDrawings> {
    let saved = saved.and_then(|j| j.ply_drawings);
    let files = extra.ply_drawing_files.map(|f| match f {
        DrawingFilesArg::PerPly => Files::PerPly,
        DrawingFilesArg::OneFile => Files::OneFile,
    });
    let turn = match extra.ply_drawings {
        Some(DrawingsArg::Off) => return None,
        Some(DrawingsArg::AsCut) => Turn::AsCut,
        Some(DrawingsArg::AsDrawn) => Turn::AsDrawn,
        None if saved.is_none() && files.is_none() => return None,
        None => saved.map_or(Turn::AsCut, |d| d.turn),
    };
    Some(PlyDrawings { turn, files: files.or(saved.map(|d| d.files)).unwrap_or(Files::PerPly) })
}

fn parse_paper(s: &str) -> Result<Paper, String> {
    let p = match s.to_ascii_lowercase().as_str() {
        "a4" => Paper::A4,
        "a3" => Paper::A3,
        "letter" => Paper::Letter,
        other => match other.strip_prefix("roll:") {
            Some(w) => Paper::Roll { width_mm: w.trim().parse().map_err(|_| format!("'{w}' is not a width in mm"))? },
            None => return Err("use a4, a3, letter or roll:<width mm>".into()),
        },
    };
    p.validate().map_err(|e| e.to_string())?;
    Ok(p)
}

#[derive(Subcommand)]
enum Cmd {
    /// Nest a job and write the cut files (layout.dxf, plies.csv, labels.csv), report.pdf,
    /// layout.svg and report.json.
    Nest {
        #[command(flatten)]
        job: JobArgs,
        /// Optimisation time in seconds, for each material (default: the project's time, else 60).
        #[arg(long, short)]
        time: Option<u64>,
        /// Random seed. Runs differ anyway when several threads race against the time limit.
        #[arg(long)]
        seed: Option<u64>,
        /// Worker threads (default: all cores).
        #[arg(long)]
        workers: Option<usize>,
        /// Stop early when the search stops improving.
        #[arg(long)]
        early_stop: bool,
        /// Also write the solver instance JSON (for debugging with the sparrow CLI).
        #[arg(long)]
        dump_instance: bool,
        /// global: all plies mixed (shortest roll). by-kit: each kit on its own
        /// section of roll, one after another. Default: the project's setting, else global.
        #[arg(long, value_enum)]
        grouping: Option<GroupingArg>,
        #[command(flatten)]
        extra: OutArgs,
    },
    /// Write the files of the nest saved in a .plyroll project, without nesting again.
    Export {
        /// The project.
        project: PathBuf,
        /// Output folder.
        #[arg(long, short, default_value = "out")]
        out: PathBuf,
        #[command(flatten)]
        extra: OutArgs,
    },
    /// List the layup order of every kit in a .plyroll project (set in the app).
    Layup {
        /// The project.
        project: PathBuf,
    },
    /// List the rolls in the inventory.
    Rolls {
        /// Roll inventory (TOML).
        #[arg(default_value = "rolls.toml")]
        file: PathBuf,
    },
    /// Import a job and write orientation.svg (0° axes and fibre directions) without nesting.
    Check {
        #[command(flatten)]
        job: JobArgs,
    },
    /// Convert a job CSV into a .plyroll project for the orientation editor.
    Convert {
        /// Job CSV.
        job: PathBuf,
        /// Project file to write (default: the CSV name with .plyroll).
        #[arg(long, short)]
        out: Option<PathBuf>,
        #[command(flatten)]
        import: ImportArgs,
    },
    /// List the parts found in DXF files: size, edges, fibre-layer lines, warnings.
    Inspect {
        files: Vec<PathBuf>,
        #[command(flatten)]
        import: ImportArgs,
    },
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).format_timestamp(None).init();
    let code = match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            1
        }
    };
    std::process::exit(code);
}

fn run() -> Result<i32> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Inspect { files, import } => inspect(&files, &import.options()),
        Cmd::Convert { job, out, import } => {
            let rows = read_job_csv(&job)?;
            let name = job.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "project".into());
            let o = import.options();
            let settings = project::ImportSettings { units: o.units, join_tol: o.join_tol, gap_tol: o.gap_tol, curve_tol: o.curve_tol };
            let (built, warnings) = Project::from_job(&name, &rows, settings)?;
            for w in &warnings {
                eprintln!("warning: {w}");
            }
            let out = out.unwrap_or_else(|| job.with_extension(project::EXTENSION));
            built.save(&out)?;
            println!("wrote {} ({} ply shapes)", out.display(), built.plies.len());
            Ok(0)
        }
        Cmd::Check { job } => {
            for On { plies, material, .. } in &prepare(&job)?.nests {
                println!("{} ply shapes, material {} ({:.0} mm roll, {:.0} mm usable)", plies.len(), material.name, material.roll_width, material.usable_width());
                print_ply_table(plies);
            }
            println!("\nwrote {}", job.out.join("orientation.svg").display());
            Ok(0)
        }
        Cmd::Layup { project } => {
            let proj = Project::load(&project)?;
            let states = proj.layup_states();
            if states.is_empty() {
                println!("no plies with quantities in {}", project.display());
            }
            for s in &states {
                let status = match s.status {
                    LayupStatus::Unset => "no order set; listed in project order",
                    LayupStatus::Check => "NOT CONFIRMED",
                    LayupStatus::Ok => "confirmed",
                };
                let kit = s.kit.as_ref().map_or_else(|| "no kit".to_string(), |k| format!("kit {k}"));
                println!("{kit}: {} plies, {status}", s.plies);
                for c in &s.changes {
                    println!("  changed: {c}");
                }
                for l in layup::describe(&proj, s) {
                    println!("{l}");
                }
                println!();
            }
            Ok(0)
        }
        Cmd::Rolls { file } => {
            let rolls = load_rolls(&file)?;
            let today = today_utc();
            println!("{:<12} {:<22} {:<14} {:>10}  {:<12} booked", "roll", "material", "batch", "left m", "use by");
            for r in &rolls {
                let used: f64 = r.usage.iter().map(|u| u.length_m).fold(0.0, |a, b| a + b);
                let booked = match r.usage.len() {
                    0 => "-".to_string(),
                    n => format!("{used:.2} m in {n} job{}", if n == 1 { "" } else { "s" }),
                };
                println!(
                    "{:<12} {:<22} {:<14} {:>10.2}  {:<12} {booked}{}",
                    r.id,
                    r.material,
                    if r.batch.is_empty() { "-" } else { &r.batch },
                    r.remaining_m,
                    r.expires.as_deref().unwrap_or("-"),
                    if r.expired(&today) { "  EXPIRED" } else { "" }
                );
            }
            Ok(0)
        }
        Cmd::Export { project, out, extra } => {
            let proj = Project::load(&project)?;
            let mut nests = Vec::new();
            for key in proj.cut_keys() {
                let name = proj.material_name(&key);
                // A single nest may be on a material that was changed since: it is out of date.
                let on = if proj.multi() { format!(" on {name}") } else { String::new() };
                let found = if proj.multi() { proj.results().find(|r| r.layout.material.name == name) } else { proj.result.as_ref() };
                let Some(r) = found else { bail!("{} has no saved nest{on}: nest it in the app or with `plyroll nest`", project.display()) };
                let f = proj.check_result(r);
                if !f.fresh {
                    bail!("the saved nest{on} is out of date ({}). Nest again before exporting.", f.reason.unwrap_or_default());
                }
                nests.push(r);
            }
            if nests.is_empty() {
                bail!("{} has no plies with quantities", project.display());
            }
            let on: Vec<(&Material, String)> = nests.iter().map(|r| (&r.layout.material, result_key(&r.fingerprint, r.run.seed))).collect();
            let metas = roll_metas(&project, &extra, Some(&proj), &on)?;
            let mut opts = out_options(&extra, Some(&proj.job));
            if extra.plybook.unwrap_or(proj.job.plybook) {
                opts.plybook = Some(proj.plybook(&nests.iter().map(|r| BookNest::from(*r)).collect::<Vec<_>>())?);
            }
            let jobs: Vec<JobNest> = nests
                .iter()
                .zip(metas)
                .map(|(r, meta)| JobNest { plies: &r.plies, layout: &r.layout, summary: &r.summary, run: &r.run, warnings: &r.warnings, meta })
                .collect();
            finish(&out, &jobs, &opts)
        }
        Cmd::Nest { job, time, seed, workers, early_stop, dump_instance, grouping, extra } => {
            let Prepared { nests, project } = prepare(&job)?;
            let saved = project.as_ref().map(|p| p.job.clone());
            let want_book = extra.plybook.unwrap_or(saved.as_ref().is_some_and(|j| j.plybook));
            if want_book {
                // Before the solver runs, not after.
                match &project {
                    Some(p) => p.layups_confirmed()?,
                    None => bail!("a plybook needs a layup order, which a job CSV does not have. Make a project with `plyroll convert`, set the order in the app, then nest the project"),
                }
            }
            // Also before: a wrong roll id must not cost a nest.
            let on: Vec<(&Material, String)> = nests.iter().map(|n| (&n.material, String::new())).collect();
            let metas = roll_metas(&job.job, &extra, project.as_ref(), &on)?;
            let time = time.or(saved.as_ref().map(|j| j.time_s)).unwrap_or(60);
            let grouping = grouping.map(Grouping::from).or(saved.as_ref().map(|j| j.grouping)).unwrap_or_default();
            let seed = seed.unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_secs()));
            let opts = NestOptions {
                time: Duration::from_secs(time),
                seed: Some(seed),
                workers: workers.unwrap_or(NestOptions::default().workers),
                early_stop,
                ..NestOptions::default()
            };
            // Ctrl-C stops the nest that runs; the next material gets a flag of its own.
            let current = Arc::new(Mutex::new(Arc::new(AtomicBool::new(false))));
            {
                let c = current.clone();
                let next = if nests.len() > 1 { ", then goes on to the next material" } else { "" };
                let _ = ctrlc::set_handler(move || {
                    if c.lock().is_ok_and(|f| f.swap(true, Ordering::SeqCst)) {
                        std::process::exit(130);
                    }
                    eprintln!("\nstopping, finishing with the best layout so far{next} (Ctrl-C again to abort)");
                });
            }
            let mut done = Vec::new();
            for (i, n) in nests.iter().enumerate() {
                if nests.len() > 1 {
                    println!("\n=== {} ({} of {}) ===", n.material.name, i + 1, nests.len());
                }
                print_ply_table(&n.plies);
                if dump_instance {
                    let groups = plyroll_nest::build_groups(&n.plies, &n.material)?;
                    let units = plyroll_nest::build_units(&n.plies, &n.material, &groups);
                    let inst = plyroll_nest::build_instance(&n.plies, &n.material, &groups, &units, opts.nest_tol);
                    let p = job.out.join(if i == 0 { "solver_instance.json".to_string() } else { format!("solver_instance_{}.json", i + 1) });
                    std::fs::write(&p, serde_json::to_string_pretty(&inst)?)?;
                    println!("wrote {}", p.display());
                }
                let cancel = Arc::new(AtomicBool::new(false));
                if let Ok(mut c) = current.lock() {
                    *c = cancel.clone();
                }
                let layout = solve(n, grouping, &opts, time, seed, cancel.clone())?;
                let run = RunInfo { seed, solve_seconds: layout.1, stopped: cancel.load(Ordering::SeqCst), edits: 0, kept: 0 };
                done.push((summarize(&n.plies, &layout.0), layout.0, run));
            }
            let mut opts = out_options(&extra, saved.as_ref());
            // A nest that failed verification gets no plybook; `finish` reports it.
            if want_book && let Some(p) = &project && done.iter().all(|(s, ..)| s.verification.ok) {
                let book: Vec<BookNest> = nests.iter().zip(&done).map(|(n, (_, layout, _))| BookNest { plies: &n.plies, ply_ids: &n.ply_ids, layout }).collect();
                opts.plybook = Some(p.plybook(&book)?);
            }
            let jobs: Vec<JobNest> = nests
                .iter()
                .zip(&done)
                .zip(metas)
                .map(|((n, (summary, layout, run)), meta)| JobNest { plies: &n.plies, layout, summary, run, warnings: &n.warnings, meta })
                .collect();
            finish(&job.out, &jobs, &opts)
        }
    }
}

/// Nests one material, printing progress; gives the layout and the seconds it took.
fn solve(n: &On, grouping: Grouping, opts: &NestOptions, time: u64, seed: u64, cancel: Arc<AtomicBool>) -> Result<(Layout, f64)> {
    let total: u32 = n.plies.iter().flat_map(|p| p.variants.iter().map(|v| v.qty)).sum();
    println!("\nnesting {total} plies on {} for up to {time} s ({} threads, seed {seed}); Ctrl-C stops and keeps the best layout", n.material.name, opts.workers);
    if grouping == Grouping::ByKit {
        let kits: Vec<String> = kits::kit_order(&n.plies).into_iter().map(|k| k.unwrap_or_else(|| "(no kit)".into())).collect();
        println!("kit by kit, in this order along the roll: {}", kits.join(", "));
    }
    let start = Instant::now();
    let mut best = f64::INFINITY;
    let mut printed = (f64::INFINITY, Duration::ZERO);
    let mut section = usize::MAX;
    let layout = nest_job(
        &n.plies,
        &n.material,
        grouping,
        opts,
        |p| {
            if let Some(s) = &p.section
                && s.index != section
            {
                section = s.index;
                best = f64::INFINITY;
                printed = (f64::INFINITY, Duration::ZERO);
                println!("  kit {} ({} of {})", s.kit.as_deref().unwrap_or("(no kit)"), s.index + 1, s.count);
            }
            best = best.min(p.length);
            // Print at most every 2 s, or on a >0.5% improvement.
            if best < printed.0 * 0.995 || (best < printed.0 && p.elapsed >= printed.1 + Duration::from_secs(2)) {
                printed = (best, p.elapsed);
                println!("  [{:>6.1} s {:<8}] length {:>9.1} mm   density {:>5.1}%", p.elapsed.as_secs_f64(), p.phase, best, p.density * 100.0);
            }
        },
        cancel,
    )?;
    Ok((layout, start.elapsed().as_secs_f64()))
}

/// Material named on the command line, from the library.
fn library_material(job: &JobArgs, name: &str) -> Result<Material> {
    let mat_path = job.materials.clone().unwrap_or_else(|| job.job.parent().unwrap_or(Path::new(".")).join("materials.toml"));
    let materials = load_materials(&mat_path)?;
    let Some(material) = materials.iter().find(|m| m.name.eq_ignore_ascii_case(name)).cloned() else {
        let names: Vec<&str> = materials.iter().map(|m| m.name.as_str()).collect();
        bail!("material '{}' not found in {} (available: {})", name, mat_path.display(), names.join(", "));
    };
    Ok(material)
}

/// The plies cut from one material.
struct On {
    plies: Vec<PlyShape>,
    /// Project ply id of each entry in `plies` (zeros for a job CSV).
    ply_ids: Vec<u64>,
    material: Material,
    warnings: Vec<String>,
}

/// A job ready to nest.
struct Prepared {
    /// One per material with plies to cut, in the project's order.
    nests: Vec<On>,
    /// The project it came from, with any `--auto-split` applied.
    project: Option<Project>,
}

/// Loads job + material, writes the orientation preview.
fn prepare(job: &JobArgs) -> Result<Prepared> {
    let mut loaded = if is_project(&job.job) { Some(Project::load(&job.job)?) } else { None };
    if job.material.is_some() && let Some(proj) = loaded.as_ref().filter(|p| p.multi()) {
        let names: Vec<&str> = proj.slots().iter().map(|s| s.material.name.as_str()).collect();
        bail!("project {} has several materials ({}), so -m cannot replace them. Leave it out to nest each on its own, or change them in the app", job.job.display(), names.join(", "));
    }
    let chosen = job.material.as_deref().map(|n| library_material(job, n)).transpose()?;
    let ready = if let Some(mut proj) = loaded.take() {
        // A project brings its own materials and number of sets.
        if job.auto_split {
            let n = proj.auto_split(chosen.as_ref())?;
            if n > 0 {
                println!("split {n} angle{} wider than the roll", if n == 1 { "" } else { "s" });
            }
        }
        if chosen.is_none() && proj.job.material.is_none() {
            bail!("project {} has no material yet: pick one in the app, or pass -m <name>", job.job.display());
        }
        let explain = |e: anyhow::Error| {
            let msg = format!("project {}: {e:#}", job.job.display());
            if !job.auto_split && msg.contains("wider than the roll") { anyhow::anyhow!("{msg}\nor pass --auto-split") } else { anyhow::anyhow!(msg) }
        };
        let inputs = if proj.multi() {
            let keys = proj.cut_keys();
            if keys.is_empty() {
                bail!("project {}: no plies with quantities in the project", job.job.display());
            }
            keys.iter().map(|k| proj.nest_input_on(proj.material_name(k))).collect::<Result<Vec<_>>>().map_err(explain)?
        } else {
            vec![proj.nest_input(chosen.as_ref()).map_err(explain)?]
        };
        if proj.job.sets > 1 {
            println!("{} sets: every quantity is multiplied by {}", proj.job.sets, proj.job.sets);
        }
        let nests = inputs.into_iter().map(|i| On { plies: i.plies, ply_ids: i.ply_ids, material: i.material, warnings: i.warnings }).collect();
        Prepared { nests, project: Some(proj) }
    } else {
        let Some(material) = chosen else { bail!("--material is required for a job CSV") };
        let rows = read_job_csv(&job.job)?;
        let mut loaded = load_job(&rows, &job.import.options())?;
        if job.auto_split {
            let n = plyroll_core::split::auto_split_plies(&mut loaded.plies, &material);
            if n > 0 {
                println!("split {n} angle{} wider than the roll", if n == 1 { "" } else { "s" });
            }
        }
        let ids = vec![0; loaded.plies.len()];
        let (plies, ply_ids) = plyroll_core::split::expand(&loaded.plies, &ids, &material)?;
        let wide = plyroll_core::split::too_wide(&plies, &material);
        if !wide.is_empty() {
            bail!("wider than the roll ({:.0} mm usable); pass --auto-split to split them:\n  {}", material.usable_width(), wide.join("\n  "));
        }
        Prepared { nests: vec![On { plies, ply_ids, material, warnings: loaded.warnings }], project: None }
    };
    for w in ready.nests.iter().flat_map(|n| &n.warnings) {
        eprintln!("warning: {w}");
    }
    std::fs::create_dir_all(&job.out).with_context(|| format!("cannot create {}", job.out.display()))?;
    let all: Vec<PlyShape> = ready.nests.iter().flat_map(|n| n.plies.iter().cloned()).collect();
    export::write_orientation_preview(&job.out.join("orientation.svg"), &all)?;
    Ok(ready)
}

fn is_project(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case(project::EXTENSION))
}

fn print_ply_table(plies: &[PlyShape]) {
    println!("\n{:<22} {:>9} {:>9} {:>8}  {:<13} variants", "shape", "w mm", "h mm", "0° ref", "from");
    for p in plies {
        let b = BBox::of(&p.shape.outer.flatten(0.1, FlattenMode::Inscribed));
        let vs: Vec<String> = p.variants.iter().map(|v| format!("{:+}°×{}", v.angle_deg, v.qty)).collect();
        let flags = [(p.cosmetic, "cosmetic"), (p.shape.mirrored_on_import, "mirrored"), (!p.shape.holes.is_empty(), "holes")]
            .iter()
            .filter(|f| f.0)
            .map(|f| f.1)
            .collect::<Vec<_>>()
            .join(",");
        println!(
            "{:<22} {:>9.1} {:>9.1} {:>7.1}°  {:<13} {}{}",
            p.shape.name,
            b.width(),
            b.height(),
            p.ref_deg,
            format!("{:?}", p.ref_origin),
            vs.join(" "),
            if flags.is_empty() { String::new() } else { format!("  [{flags}]") }
        );
    }
}

/// Optional outputs from the command line and the project (the plybook is added later).
fn out_options(extra: &OutArgs, saved: Option<&project::JobSettings>) -> OutputOptions {
    OutputOptions { templates: extra.templates.or(saved.and_then(|j| j.templates)), ply_drawings: ply_drawings(extra, saved), plybook: None }
}

/// Report details for each nest: its material, and the key that identifies a
/// saved nest (empty for a new one), so a booking of it on the roll is not
/// counted twice. Rolls given on the command line go to their own material.
fn roll_metas(job: &Path, extra: &OutArgs, proj: Option<&Project>, nests: &[(&Material, String)]) -> Result<Vec<ReportMeta>> {
    let name = job.file_stem().map_or_else(|| "job".to_string(), |s| s.to_string_lossy().into_owned());
    // One date for all, so the reports and the plybook can be matched.
    let base = ReportMeta::new(name);
    let path = extra.rolls.clone().unwrap_or_else(|| job.parent().unwrap_or(Path::new(".")).join("rolls.toml"));
    let mut given: Vec<Option<RollInfo>> = vec![None; nests.len()];
    let info = |id: &str, at: Option<usize>| -> Result<(usize, RollInfo)> {
        let rolls = load_rolls(&path).with_context(|| format!("roll '{id}' needs the inventory"))?;
        let Some(roll) = rolls.iter().find(|r| r.id.eq_ignore_ascii_case(id)) else { bail!("roll '{id}' is not in {}", path.display()) };
        let fits = |i: &usize| roll.material.eq_ignore_ascii_case(&nests[*i].0.name);
        let Some(i) = at.map_or_else(|| (0..nests.len()).find(fits), |i| Some(i).filter(fits)) else {
            let names: Vec<&str> = at.map_or_else(|| nests.iter().map(|n| n.0.name.as_str()).collect(), |i| vec![nests[i].0.name.as_str()]);
            bail!("roll '{}' is {}, but the job is nested on {}", roll.id, roll.material, names.join(" and "));
        };
        Ok((i, RollInfo::of(roll, &nests[i].1, &today_utc())))
    };
    for id in &extra.roll {
        let (i, r) = info(id, None)?;
        if let Some(old) = given[i].as_ref().filter(|o| o.id != r.id) {
            bail!("rolls '{}' and '{}' are both {}; a material is cut from one roll", old.id, r.id, nests[i].0.name);
        }
        given[i] = Some(r);
    }
    for (i, g) in given.iter_mut().enumerate().filter(|(_, g)| g.is_none()) {
        // With -m the project's first material goes by another name.
        let slot = proj.and_then(|p| if p.multi() { p.slot(&nests[i].0.name) } else { p.slots().into_iter().next() });
        let saved = slot.and_then(|s| s.roll.map(str::to_string)).or_else(|| proj.filter(|p| !p.multi()).and_then(|p| p.job.roll.clone()));
        let Some(id) = saved else { continue };
        match info(&id, Some(i)) {
            Ok((_, r)) => *g = Some(r),
            // A roll the project picked but this machine has no inventory for is only a warning.
            Err(e) => eprintln!("warning: {e:#}; the report has no roll"),
        }
    }
    for r in given.iter().flatten().filter(|r| r.expired) {
        eprintln!("warning: roll '{}' expired on {}", r.id, r.expires.as_deref().unwrap_or_default());
    }
    Ok(given.into_iter().map(|r| base.clone().with_roll(r)).collect())
}

/// Writes the files and prints the numbers of every nest.
fn finish(out: &Path, nests: &[JobNest], opts: &OutputOptions) -> Result<i32> {
    std::fs::create_dir_all(out).with_context(|| format!("cannot create {}", out.display()))?;
    let written = write_job(out, nests, opts)?;
    let mut failed = false;
    for n in nests {
        if nests.len() > 1 {
            println!("\n=== {} ===", n.layout.material.name);
        }
        failed |= !print_nest(n);
    }
    if failed {
        let places: Vec<String> = written.iter().filter(|f| f.ends_with("layout.svg")).map(|f| f.display().to_string()).collect();
        let whole = if nests.len() > 1 { "No cut files are written for any material. " } else { "" };
        println!("\n{whole}See {} and the report.json next to it for diagnosis", places.join(", "));
        return Ok(2);
    }
    // Ply drawings folders as one entry, not a name per ply.
    let mut names: Vec<String> = Vec::new();
    let mut drawn: Vec<(String, usize)> = Vec::new();
    for f in &written {
        let rel = f.strip_prefix(out).unwrap_or(f);
        match rel.parent().filter(|p| p.ends_with(plyroll_core::drawings::FOLDER)) {
            None => names.push(rel.display().to_string()),
            Some(p) => match drawn.iter_mut().find(|d| *d.0 == *p.display().to_string()) {
                Some(d) => d.1 += 1,
                None => drawn.push((p.display().to_string(), 1)),
            },
        }
    }
    names.extend(drawn.into_iter().map(|(f, n)| format!("{f}/ ({n} drawings)")));
    println!("\nwrote {}/{{{}}}", out.display(), names.join(", "));
    Ok(0)
}

/// Prints one nest's numbers; false when it failed verification.
fn print_nest(n: &JobNest) -> bool {
    let JobNest { layout, summary: sum, meta, .. } = n;
    let m = &layout.material;
    let report = &sum.verification;
    println!("\nused length   {:.1} mm  ({:.3} m² of roll)", layout.used_length, sum.roll_area_m2);
    println!("utilisation   {:.1}% of roll, {:.1}% of usable area", 100.0 * sum.utilization_of_roll, 100.0 * sum.utilization_of_usable_area);
    if let Some(c) = sum.material_cost {
        println!("material cost {c:.2}");
    }
    match report.min_gap {
        Some(g) => println!("smallest gap  {g:.3} mm (spacing {:.3} mm)", m.spacing),
        None => println!("smallest gap  -"),
    }
    println!("fibre error   max {:.4}° (tolerance {:.2}°)", report.max_fibre_deviation, m.angle_tolerance);
    if !report.ok {
        eprintln!("\nVERIFICATION FAILED — no cut files written:");
        for i in &report.issues {
            eprintln!("  - {i}");
        }
        return false;
    }
    println!("verification  passed");
    if let Some(r) = &meta.roll {
        let need = layout.used_length / 1000.0;
        if need > r.before_m + 1e-9 {
            eprintln!("warning: NOT ENOUGH ROLL: the job needs {need:.2} m, roll '{}' has {:.2} m", r.id, r.before_m);
        } else {
            println!("roll          {} (batch {}): {:.2} m before, {:.2} m after", r.id, if r.batch.is_empty() { "-" } else { &r.batch }, r.before_m, r.before_m - need);
        }
    }
    for s in &layout.sections {
        println!("  kit {:<12} {:>9.1} .. {:>9.1} mm", s.kit.as_deref().unwrap_or("(no kit)"), s.start, s.end);
    }
    true
}

/// Lists the faces of a STEP model by part, and whether each lies flat.
fn inspect_step(f: &std::path::Path) -> bool {
    let v = match plyroll_core::step::Model::load(f) {
        Ok(m) => m.view(),
        Err(e) => {
            println!("  error: {e:#}");
            return false;
        }
    };
    for (b, name) in v.bodies.iter().enumerate() {
        println!("  {name}");
        for (i, x) in v.faces.iter().enumerate().filter(|x| x.1.body == b) {
            match x.area {
                Some(a) => println!("    face {:<5} {:<14} area {a:>10.1} mm²", i + 1, x.kind),
                None => println!("    face {:<5} cannot be a ply: {}", i + 1, x.reason.as_deref().unwrap_or("unreadable")),
            }
        }
    }
    for w in &v.warnings {
        println!("  warning: {w}");
    }
    println!("  Pick the faces of each ply in the app's 3D view.");
    true
}

fn inspect(files: &[PathBuf], opts: &ImportOptions) -> Result<i32> {
    if files.is_empty() {
        bail!("give one or more DXF or STEP files");
    }
    let mut failed = false;
    for f in files {
        println!("{}", f.display());
        if plyroll_core::step::is_step(f) {
            failed |= !inspect_step(f);
            continue;
        }
        match import_dxf(f, opts) {
            Ok(res) => {
                for s in &res.shapes {
                    let b = BBox::of(&s.outer.flatten(0.1, FlattenMode::Inscribed));
                    let longest = s.outer.straight_segments().into_iter().max_by(|a, b| a.0.total_cmp(&b.0));
                    println!(
                        "  {:<20} {:>8.1} x {:>8.1} mm  area {:>10.1} mm²  holes {}  marks {}  longest edge {}  fibre layer {}",
                        s.name,
                        b.width(),
                        b.height(),
                        s.area(0.01),
                        s.holes.len(),
                        s.marks.len(),
                        longest.map_or("-".into(), |(l, a)| format!("{l:.1} mm @ {a:.1}°")),
                        s.layer_ref_deg.map_or("-".into(), |a| format!("{a:.1}°"))
                    );
                }
                for w in &res.warnings {
                    println!("  warning: {w}");
                }
            }
            Err(e) => {
                failed = true;
                println!("  error: {e:#}");
            }
        }
    }
    Ok(if failed { 1 } else { 0 })
}
