// The UI talks to the project only through this interface: the Tauri
// implementation calls Rust commands; the mock lets the editor run in a
// plain browser (npm run dev) with real demo data.

import type { AppView, Edit, ImportReport, ImportSettings, JobSettings, LayupStep, LibraryView, Material, ModelData, ModelPly, NestDone, NestProgress, NestStarted, Pattern, RefPick, Roll, RollsView, SourceFile, Split, Variant } from "./types";

export interface Backend {
  readonly kind: "tauri" | "mock";
  state(): Promise<AppView>;
  newProject(): Promise<AppView>;
  openProject(path: string): Promise<AppView>;
  saveProject(path: string | null): Promise<AppView>;
  importDxf(paths: string[]): Promise<{ view: AppView; report: ImportReport }>;
  reload(): Promise<{ view: AppView; report: ImportReport }>;
  /** New units / tolerances; re-reads the project's DXFs with them (one undo step). */
  setImport(settings: ImportSettings): Promise<{ view: AppView; report: ImportReport }>;
  /** The project's DXFs and the units each declares. */
  importSources(): Promise<SourceFile[]>;
  // 3D models (STEP)
  openModel(path: string): Promise<ModelData>;
  /** Lays faces flat to look at; `inside`: seen from the inner side of the first. */
  flattenFaces(path: string, faces: number[], inside: boolean): Promise<Pattern>;
  /** Adds faces as a ply, or with `id` gives that ply their outline. */
  addStepPly(path: string, faces: number[], inside: boolean, name: string, id: number | null): Promise<AppView>;
  /** Where the project's plies lie on a model. */
  modelPlies(path: string): Promise<ModelPly[]>;
  setReference(ids: number[], pick: RefPick): Promise<AppView>;
  setVariants(ids: number[], variants: Variant[]): Promise<AppView>;
  /** Sets (or with null removes) the split of one angle of a ply. */
  setSplit(id: number, variant: number, split: Split | null): Promise<AppView>;
  /** Splits every angle that is wider than the roll and not split yet. */
  autoSplit(): Promise<AppView>;
  setCosmetic(ids: number[], on: boolean): Promise<AppView>;
  setMirrored(ids: number[], on: boolean): Promise<AppView>;
  rename(id: number, name: string): Promise<AppView>;
  remove(ids: number[]): Promise<AppView>;
  /** Adds a material to the project. */
  addMaterial(m: Material): Promise<AppView>;
  /** Puts a material in place of `name` (null: the first, or none yet); its plies go along. */
  replaceMaterial(name: string | null, m: Material): Promise<AppView>;
  /** Refused while plies are cut from it. */
  removeMaterial(name: string): Promise<AppView>;
  /** Cuts every angle of these plies from a material of the project. */
  setPlyMaterial(ids: number[], name: string): Promise<AppView>;
  /** Saves the order and notes of one kit (null = plies without a kit). */
  setLayup(kit: string | null, steps: LayupStep[], notes: string): Promise<AppView>;
  /** Accepts a kit's order as listed now, or takes that back. */
  confirmLayup(kit: string | null, on: boolean): Promise<AppView>;
  undo(): Promise<AppView>;
  redo(): Promise<AppView>;
  setJob(job: JobSettings): Promise<AppView>;
  // Material library (app config folder; same TOML as the CLI)
  library(): Promise<LibraryView>;
  /** Adds or replaces; `original` is the name before editing. */
  saveMaterial(original: string | null, m: Material): Promise<LibraryView>;
  deleteMaterial(name: string): Promise<LibraryView>;
  importMaterials(path: string): Promise<LibraryView>;
  // Roll inventory (rolls.toml next to the material library)
  rolls(): Promise<RollsView>;
  /** Adds or replaces; `original` is the id before editing. Usage history is kept by the backend. */
  saveRoll(original: string | null, r: Roll): Promise<RollsView>;
  deleteRoll(id: string): Promise<RollsView>;
  /** Takes the used length of a material's nest off its roll. */
  bookRoll(material: string): Promise<RollsView>;
  /** Puts that booking back on the roll. */
  unbookRoll(material: string): Promise<RollsView>;
  // Nesting
  /** Nests one material. With `keepLocked`, its nest's locked plies stay and the rest is nested after them. */
  startNest(material: string, keepLocked?: boolean): Promise<NestStarted>;
  stopNest(): Promise<void>;
  onNest(on: { progress: (p: NestProgress) => void; done: (d: NestDone) => void }): Promise<() => void>;
  /** Moves, turns or locks plies of a material's nest (its own undo). */
  editResult(material: string, edit: Edit): Promise<AppView>;
  undoEdit(material: string, redo: boolean): Promise<AppView>;
  /** Writes the cut files of every material's nest; returns the paths. */
  exportResult(dir: string): Promise<string[]>;
  // Native dialogs
  pickProjectToOpen(): Promise<string | null>;
  pickProjectToSave(suggested: string): Promise<string | null>;
  /** DXF drawings and STEP models. */
  pickImportFiles(): Promise<string[]>;
  pickMaterialsFile(): Promise<string | null>;
  /** Opens at `defaultPath` when given (e.g. the project's folder). */
  pickFolder(defaultPath?: string): Promise<string | null>;
  confirm(message: string, okLabel?: string): Promise<boolean>;
  /** Files dropped on the window (paths). Returns an unsubscribe function. */
  onFileDrop(cb: (paths: string[]) => void): Promise<() => void>;
  /** Asks before closing with unsaved changes. */
  onCloseRequested(isDirty: () => boolean): Promise<void>;
}

export function isTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export async function createBackend(): Promise<Backend> {
  if (isTauri()) {
    const m = await import("./tauri-backend");
    return m.tauriBackend;
  }
  const m = await import("./mock-backend");
  return m.createMockBackend();
}
