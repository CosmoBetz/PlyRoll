import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { listen } from "@tauri-apps/api/event";
import { open, save, ask } from "@tauri-apps/plugin-dialog";
import type { Backend } from "./backend";
import type { AppView, ImportReport, LibraryView, ModelData, ModelPly, NestDone, NestProgress, NestStarted, Pattern, RollsView, SourceFile } from "./types";

type Imported = { view: AppView; report: ImportReport };

export const tauriBackend: Backend = {
  kind: "tauri",
  state: () => invoke<AppView>("get_state"),
  newProject: () => invoke<AppView>("new_project"),
  openProject: (path) => invoke<AppView>("open_project", { path }),
  saveProject: (path) => invoke<AppView>("save_project", { path }),
  importDxf: (paths) => invoke<Imported>("import_dxf", { paths }),
  reload: () => invoke<Imported>("reload_sources"),
  setImport: (settings) => invoke<Imported>("set_import", { settings }),
  importSources: () => invoke<SourceFile[]>("import_sources"),
  openModel: (path) => invoke<ModelData>("open_model", { path }),
  flattenFaces: (path, faces, inside) => invoke<Pattern>("flatten_faces", { path, faces, inside }),
  addStepPly: (path, faces, inside, name, id) => invoke<AppView>("add_step_ply", { path, faces, inside, name, id }),
  modelPlies: (path) => invoke<ModelPly[]>("get_model_plies", { path }),
  setReference: (ids, pick) => invoke<AppView>("set_reference", { ids, pick }),
  setVariants: (ids, variants) => invoke<AppView>("set_variants", { ids, variants }),
  setSplit: (id, variant, split) => invoke<AppView>("set_split", { id, variant, split }),
  autoSplit: () => invoke<AppView>("auto_split"),
  setCosmetic: (ids, on) => invoke<AppView>("set_cosmetic", { ids, on }),
  setMirrored: (ids, on) => invoke<AppView>("set_mirrored", { ids, on }),
  rename: (id, name) => invoke<AppView>("rename_ply", { id, name }),
  remove: (ids) => invoke<AppView>("remove_plies", { ids }),
  addMaterial: (material) => invoke<AppView>("add_material", { material }),
  replaceMaterial: (name, material) => invoke<AppView>("replace_material", { name, material }),
  removeMaterial: (name) => invoke<AppView>("remove_material", { name }),
  setPlyMaterial: (ids, name) => invoke<AppView>("set_ply_material", { ids, name }),
  setLayup: (kit, steps, notes) => invoke<AppView>("set_layup", { kit, steps, notes }),
  confirmLayup: (kit, on) => invoke<AppView>("confirm_layup", { kit, on }),
  undo: () => invoke<AppView>("undo"),
  redo: () => invoke<AppView>("redo"),
  setJob: (job) => invoke<AppView>("set_job", { job }),
  library: () => invoke<LibraryView>("get_library"),
  saveMaterial: (original, material) => invoke<LibraryView>("save_material", { original, material }),
  deleteMaterial: (name) => invoke<LibraryView>("delete_material", { name }),
  importMaterials: (path) => invoke<LibraryView>("import_materials", { path }),
  rolls: () => invoke<RollsView>("get_rolls"),
  saveRoll: (original, roll) => invoke<RollsView>("save_roll", { original, roll }),
  deleteRoll: (id) => invoke<RollsView>("delete_roll", { id }),
  bookRoll: (material) => invoke<RollsView>("book_roll", { material }),
  unbookRoll: (material) => invoke<RollsView>("unbook_roll", { material }),
  startNest: (material, keepLocked = false) => invoke<NestStarted>("start_nest", { material, keepLocked }),
  stopNest: () => invoke<void>("stop_nest"),
  async onNest(on) {
    const a = await listen<NestProgress>("nest-progress", (e) => on.progress(e.payload));
    const b = await listen<NestDone>("nest-done", (e) => on.done(e.payload));
    return () => {
      a();
      b();
    };
  },
  editResult: (material, edit) => invoke<AppView>("edit_result", { material, edit }),
  undoEdit: (material, redo) => invoke<AppView>("undo_edit", { material, redo }),
  exportResult: (dir) => invoke<string[]>("export_result", { dir }),

  async pickProjectToOpen() {
    const r = await open({ multiple: false, directory: false, filters: [{ name: "PlyRoll project", extensions: ["plyroll"] }] });
    return typeof r === "string" ? r : null;
  },
  async pickProjectToSave(suggested) {
    return (await save({ defaultPath: suggested, filters: [{ name: "PlyRoll project", extensions: ["plyroll"] }] })) ?? null;
  },
  async pickImportFiles() {
    const r = await open({ multiple: true, directory: false, filters: [{ name: "DXF drawing or STEP model", extensions: ["dxf", "DXF", "step", "STEP", "stp", "STP"] }] });
    if (!r) return [];
    return Array.isArray(r) ? r : [r];
  },
  async pickMaterialsFile() {
    const r = await open({ multiple: false, directory: false, filters: [{ name: "Material library", extensions: ["toml"] }] });
    return typeof r === "string" ? r : null;
  },
  async pickFolder(defaultPath) {
    const r = await open({ multiple: false, directory: true, title: "Folder for the cut files", defaultPath });
    return typeof r === "string" ? r : null;
  },
  confirm: (message, okLabel = "OK") => ask(message, { title: "PlyRoll", kind: "warning", okLabel, cancelLabel: "Cancel" }),
  async onFileDrop(cb) {
    return getCurrentWebview().onDragDropEvent((e) => {
      if (e.payload.type === "drop") cb(e.payload.paths);
    });
  },
  async onCloseRequested(isDirty) {
    await getCurrentWindow().onCloseRequested(async (e) => {
      if (isDirty() && !(await ask("The project has unsaved changes. Close anyway?", { title: "PlyRoll", kind: "warning", okLabel: "Close without saving" }))) {
        e.preventDefault();
      }
    });
  },
};
