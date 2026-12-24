// Mirrors the Rust view model (plyroll-core view.rs, app main.rs).

export type Status = "unset" | "check" | "ok";
export type RefOrigin = "manual" | "drawing-x" | "drawing-y" | "longest-edge" | "bounding-box" | "from-layer";
export type XY = [number, number];

export interface Variant {
  angle_deg: number;
  qty: number;
  kit: string | null;
  /** How this angle is cut into pieces when it is wider than the roll; absent = not split. */
  split?: Split | null;
  /** Name of the material it is cut from; absent = the project's first material. */
  material?: string | null;
}

/** An infinite cut line through `p` in direction `dir_deg`, drawing coordinates. */
export interface CutLine {
  p: { x: number; y: number };
  dir_deg: number;
}

export type Split =
  | { mode: "auto"; overlap: number; pieces?: number | null }
  | { mode: "manual"; lines: CutLine[]; overlap: number };

export interface PieceView {
  width: number;
  fits: boolean;
  outline: XY[];
  holes: XY[][];
}

/** How one angle of a ply lies across the roll (needs a material and a 0°). */
export interface VariantFit {
  /** Fibre direction in the drawing; turning by minus this puts it along the roll. */
  fibre_deg: number;
  width: number;
  usable: number;
  fits: boolean;
  /** Cut lines in use, drawing coordinates (computed for an automatic split). */
  lines: CutLine[];
  /** Pieces, top of the roll view first; empty when not split. */
  pieces: PieceView[];
  error: string | null;
}

export interface Edge {
  /** 0 = outline, k = hole k-1 */
  contour: number;
  seg: number;
  a: XY;
  b: XY;
  len: number;
  /** degrees from drawing X, (-90, 90] */
  angle: number;
}

export interface Mark {
  pts: XY[];
  closed: boolean;
}

export interface Ply {
  id: number;
  name: string;
  file: string;
  part: string;
  status: Status;
  note: string | null;
  ref_deg: number | null;
  ref_origin: RefOrigin | null;
  layer_ref_deg: number | null;
  cosmetic: boolean;
  mirrored: boolean;
  /** For a ply from a 3D model: the model axis along x of the drawing. */
  model_axis?: "X" | "Y" | null;
  variants: Variant[];
  total_qty: number;
  area: number;
  bbox: [number, number, number, number];
  outline: XY[];
  holes: XY[][];
  marks: Mark[];
  edges: Edge[];
  /** Per variant, null without a material or 0°. */
  fit: (VariantFit | null)[];
}

export interface Readiness {
  ok: boolean;
  message: string;
}

export interface AppView {
  name: string;
  path: string | null;
  dirty: boolean;
  can_undo: boolean;
  can_redo: boolean;
  plies: Ply[];
  ready: Readiness;
  job: JobSettings;
  import: ImportSettings;
  /** The project's materials with their nests, the first material first (one entry without a material when none is chosen). */
  nests: MaterialNest[];
  /** Id of the running nest. */
  running: number | null;
  /** Angles wider than the roll with no split yet. */
  too_wide: number;
  /** Layup order of every kit, checked against the quantities. */
  layups: LayupState[];
  /** STEP files the plies come from. */
  models: string[];
}

/** One material of the project and its last nest. */
export interface MaterialNest {
  material: Material | null;
  /** Id of the roll it is cut from. */
  roll: string | null;
  /** Pieces to cut, all sets (0 when it cannot be nested yet). */
  plies: number;
  /** Has angles to cut; others are left out of the export. */
  used: boolean;
  /** Its plies are ready and a material is chosen. */
  ready: Readiness;
  result: ResultView | null;
  /** Hand edits of the result, apart from the project's undo. */
  can_undo_edit: boolean;
  can_redo_edit: boolean;
}

/** One line of a layup (plyroll-core layup.rs): a ply, or work between plies that is not cut from the roll. */
export type LayupStep = { kind: "ply"; ply: number; angle_deg: number; material?: string | null; note?: string } | { kind: "work"; text: string };

export interface LayupItem {
  step: LayupStep;
  /** Not in the saved order; added at the end. */
  added: boolean;
}

export interface LayupState {
  kit: string | null;
  /** "unset": no order saved; "check": not confirmed, or the plies changed since. */
  status: Status;
  items: LayupItem[];
  /** Plies in one set. */
  plies: number;
  notes: string;
  /** What changed since the order was saved. */
  changes: string[];
}

export type MaterialKind = "ud" | "twill";

/** plyroll-core model.rs Material; lengths in mm, angles in degrees. */
export interface Material {
  name: string;
  kind: MaterialKind;
  roll_width: number;
  edge_trim: number;
  lead_trim: number;
  spacing: number;
  angle_tolerance: number;
  tolerance_step: number;
  warp_weft_interchangeable: boolean;
  cost_per_m2: number | null;
}

/** "global": all plies mixed; "by-kit": one section of roll per kit, one after another. */
export type Grouping = "global" | "by-kit";

/** Paper for the 1:1 templates (templates.pdf). */
export type Paper = { kind: "a4" } | { kind: "a3" } | { kind: "letter" } | { kind: "roll"; width_mm: number };

export interface JobSettings {
  material: Material | null;
  /** Materials after the first (plyroll-core materials.rs). */
  more_materials?: { material: Material; roll?: string | null }[];
  time_s: number;
  sets: number;
  grouping: Grouping;
  /** Id of the inventory roll the first material is cut from (absent = none). */
  roll?: string | null;
  /** Also export templates.pdf on this paper (absent = no templates). */
  templates?: Paper | null;
  /** Also export a DXF of every ply at every angle, for the plybook (absent = none). */
  ply_drawings?: PlyDrawings | null;
  /** Also export plybook.pdf; needs a confirmed layup order for every kit. */
  plybook?: boolean;
}

/** Ply drawings (plyroll-core drawings.rs): turned as cut (fibre along x) or as drawn in CAD; one file per ply or one file. */
export interface PlyDrawings {
  turn: "as-cut" | "as-drawn";
  files: "per-ply" | "one-file";
}

/** One nest booked on a roll (plyroll-core rolls.rs). */
export interface Usage {
  job: string;
  date: string;
  length_m: number;
  /** ResultView.key of the nest. */
  result: string;
}

export interface Roll {
  id: string;
  /** Material name in the library. */
  material: string;
  batch: string;
  remaining_m: number;
  /** YYYY-MM-DD */
  expires?: string | null;
  note?: string;
  usage?: Usage[];
}

export interface RollsView {
  path: string;
  rolls: Roll[];
  error: string | null;
  /** YYYY-MM-DD, for expiry. */
  today: string;
}

/** One kit's stretch of roll in a kit-by-kit nest, roll x in mm. */
export interface LayoutSection {
  kit: string | null;
  start: number;
  end: number;
}

export interface SectionProgress {
  /** 0-based */
  index: number;
  count: number;
  kit: string | null;
}

export interface LibraryView {
  path: string;
  materials: Material[];
  error: string | null;
}

export interface VerifyReport {
  ok: boolean;
  issues: string[];
  min_gap: number | null;
  max_fibre_deviation: number;
  /** Placements named in an issue. */
  bad: number[];
}

export interface Summary {
  used_length_mm: number;
  roll_area_m2: number;
  parts_area_m2: number;
  utilization_of_roll: number;
  utilization_of_usable_area: number;
  material_cost: number | null;
  plies: number;
  verification: VerifyReport;
}

export interface RunInfo {
  seed: number;
  solve_seconds: number;
  stopped: boolean;
  /** Moves and turns made by hand after nesting. */
  edits: number;
  /** Locked plies kept from the previous layout; the rest was nested after them. */
  kept: number;
}

export interface ShapeGeom {
  name: string;
  outline: XY[];
  holes: XY[][];
}

export interface LayoutShapes {
  material: Material;
  shapes: ShapeGeom[];
}

/** Roll point = rotate(p, rotation°) + (tx, ty). */
export interface Placement {
  shape: number;
  angle: number;
  kit: string | null;
  copy: number;
  rotation: number;
  tx: number;
  ty: number;
  /** Fibre direction on the roll, degrees from the roll axis. */
  fibre: number;
  label: string;
  /** Smallest turn that keeps the fibres along the roll (180, or 90 on swappable twill). */
  turn: number;
}

export interface ResultView {
  fresh: boolean;
  stale_reason: string | null;
  summary: Summary;
  run: RunInfo;
  warnings: string[];
  used_length: number;
  shapes: LayoutShapes;
  placements: Placement[];
  /** Kit sections along the roll (kit-by-kit nests only). */
  sections: LayoutSection[];
  /** Identifies this nest in roll bookings. */
  key: string;
  /** Placements locked against hand edits. */
  locked: number[];
}

/** A hand edit of the result (plyroll-core edit.rs). */
export type Edit =
  | { op: "move"; indices: number[]; dx: number; dy: number }
  | { op: "rotate"; index: number; by: number }
  | { op: "lock"; indices: number[]; on: boolean };

export interface NestStarted {
  run: number;
  time_s: number;
  shapes: LayoutShapes;
}

export interface NestProgress {
  run: number;
  phase: string;
  length: number;
  density: number;
  elapsed: number;
  placements: Placement[] | null;
  sections: LayoutSection[] | null;
  section: SectionProgress | null;
}

export interface NestDone {
  run: number;
  error: string | null;
  stopped: boolean;
}

export interface ImportReport {
  added: number;
  unchanged: number;
  changed: number;
  /** Same outline at a new scale after a units change; 0° kept. */
  rescaled: number;
  warnings: string[];
}

/** "auto" reads $INSUNITS from each file (mm when unset); the others force every file. */
export type Units = "auto" | "mm" | "cm" | "m" | "inch";

/** plyroll-core project.rs ImportSettings; tolerances in mm, after scaling. */
export interface ImportSettings {
  units: Units;
  join_tol: number;
  gap_tol: number;
  curve_tol: number;
}

/** A DXF the project's plies come from. */
export interface SourceFile {
  path: string;
  found: boolean;
  /** $INSUNITS: "mm", "inch", …, "none" when unset; null when unreadable. */
  file_units: string | null;
  plies: number;
}

export type RefPick =
  | { kind: "angle"; deg: number }
  | { kind: "drawing-x" }
  | { kind: "drawing-y" }
  | { kind: "longest-edge" }
  | { kind: "bounding-box" }
  | { kind: "layer" }
  | { kind: "edge"; contour: number; seg: number }
  | { kind: "points"; a: { x: number; y: number }; b: { x: number; y: number } }
  | { kind: "rotate"; delta: number }
  | { kind: "confirm" };

/** UI state of a running nest. */
export interface LiveNest {
  run: number;
  time_s: number;
  shapes: LayoutShapes;
  placements: Placement[] | null;
  length: number | null;
  density: number | null;
  elapsed: number;
  phase: string;
  stopping: boolean;
  sections: LayoutSection[];
  section: SectionProgress | null;
}

/** A STEP model for the 3D view. Three numbers per vertex. */
export interface ModelData {
  file: string;
  unit: string | null;
  bodies: string[];
  positions: number[];
  normals: number[];
  /** Three per triangle, counter-clockwise from outside. */
  index: number[];
  faces: {
    body: number;
    start: number;
    count: number;
    kind: string;
    area: number | null;
    /** Why it cannot be a ply. */
    reason: string | null;
    /** Faces across an edge without a kink. */
    smooth: number[];
  }[];
  edges: number[][];
  warnings: string[];
}

/** Picked faces laid flat. */
export interface FlatPattern {
  outline: [number, number][];
  holes: [number, number][][];
  width: number;
  height: number;
  area: number;
  /** Model axis along x. */
  axis: "X" | "Y";
  cut_open: boolean;
  /** Per picked face: its inner side is seen. */
  inside: boolean[];
  name: string;
}
export interface Refusal {
  message: string;
  faces: number[];
}
export type Pattern = { flat: FlatPattern } | { refused: Refusal };

export interface ModelPly {
  id: number;
  /** Empty when they are no longer in the model. */
  faces: number[];
  inside: boolean;
  /** Along 0° on the faces, six numbers each. */
  lines: number[];
}
