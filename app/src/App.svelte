<script lang="ts">
  import { onMount } from "svelte";
  import { createBackend, type Backend } from "./lib/backend";
  import type { AppView, Edit, ImportReport, ImportSettings, JobSettings, LayupStep, LibraryView, LiveNest, Material, NestDone, Ply, RefPick, Roll, RollsView, SourceFile, Split, Variant } from "./lib/types";
  import { angleColor, pickLabel, variantLabel } from "./lib/geo";
  import Editor from "./lib/Editor.svelte";
  import Thumb from "./lib/Thumb.svelte";
  import Inspector from "./lib/Inspector.svelte";
  import NestView from "./lib/NestView.svelte";
  import LayupView from "./lib/LayupView.svelte";
  import SplitView from "./lib/SplitView.svelte";
  import MaterialDialog from "./lib/MaterialDialog.svelte";
  import RollsDialog from "./lib/RollsDialog.svelte";
  import ImportDialog from "./lib/ImportDialog.svelte";

  let backend = $state<Backend>();
  let view = $state<AppView>();
  let selection = $state<number[]>([]);
  let activeId = $state<number | null>(null);
  let pointsMode = $state(false);
  let preview = $state(0);
  /** Angle of the active ply whose split view is open. */
  let splitting = $state<number | null>(null);
  let filter = $state<"all" | "todo">("all");
  let autoAdvance = $state(false);
  let showHelp = $state(false);
  let toasts = $state<{ id: number; kind: "info" | "error"; text: string }[]>([]);
  let editor = $state<Editor>();
  let toastSeq = 0;
  let mode = $state<"model" | "plies" | "nest" | "layup">("plies");
  /** STEP files opened in this session; those of the plies come with the project. */
  let opened = $state<string[]>([]);
  let modelPath = $state<string | null>(null);
  let modelSeq = $state(0);
  const models = $derived([...new Set([...(view?.models ?? []), ...opened])]);
  const modelShown = $derived(modelPath && models.includes(modelPath) ? modelPath : (models[0] ?? null));
  let library = $state<LibraryView>({ path: "", materials: [], error: null });
  let showMaterials = $state(false);
  let rolls = $state<RollsView>({ path: "", rolls: [], error: null, today: "" });
  let showRolls = $state(false);
  let showImport = $state(false);
  let sources = $state<SourceFile[] | null>(null);
  let live = $state<LiveNest | null>(null);
  /** Name of the material in view (Nest); the first one when it is not in the project. */
  let matSel = $state<string | null>(null);
  const nest = $derived(view?.nests.find((n) => n.material?.name === matSel) ?? view?.nests[0]);
  const materialNames = $derived((view?.nests ?? []).flatMap((n) => (n.material ? [n.material.name] : [])));
  /** Materials still to nest after the one that runs. */
  let queue = $state<string[]>([]);
  /** Done events that arrived before startNest returned. */
  const earlyDone = new Map<number, NestDone>();

  const plies = $derived(view?.plies ?? []);
  const todo = $derived(plies.filter((p) => p.status !== "ok"));
  const listed = $derived(filter === "todo" ? plies.filter((p) => p.status !== "ok" || selection.includes(p.id)) : plies);
  const active = $derived(plies.find((p) => p.id === activeId) ?? null);
  const selectedPlies = $derived(plies.filter((p) => selection.includes(p.id)));
  const targetIds = $derived(selection.length ? selection : activeId != null ? [activeId] : []);

  function toast(text: string, kind: "info" | "error" = "info") {
    const id = ++toastSeq;
    toasts = [...toasts, { id, kind, text }];
    setTimeout(() => (toasts = toasts.filter((t) => t.id !== id)), kind === "error" ? 7000 : 3500);
  }

  /** Applies a new view and keeps the selection valid. */
  function show(v: AppView) {
    view = v;
    const ids = new Set(v.plies.map((p) => p.id));
    selection = selection.filter((id) => ids.has(id));
    if (activeId == null || !ids.has(activeId)) {
      activeId = selection[0] ?? v.plies[0]?.id ?? null;
      if (activeId != null && selection.length === 0) selection = [activeId];
    }
    if (active && preview >= active.variants.length) preview = active.variants.length ? 0 : -1;
  }

  async function run(f: () => Promise<AppView>, success?: string) {
    try {
      show(await f());
      if (success) toast(success);
      return true;
    } catch (e) {
      toast(String(e), "error");
      return false;
    }
  }

  function select(id: number, how: "replace" | "toggle" | "range" = "replace") {
    if (how === "toggle") {
      selection = selection.includes(id) ? selection.filter((x) => x !== id) : [...selection, id];
      if (selection.length === 0) selection = [id];
    } else if (how === "range" && activeId != null) {
      const ids = listed.map((p) => p.id);
      const [a, b] = [ids.indexOf(activeId), ids.indexOf(id)].sort((x, y) => x - y);
      if (a >= 0 && b >= 0) selection = ids.slice(a, b + 1);
    } else selection = [id];
    activeId = id;
    pointsMode = false;
  }

  function step(dir: 1 | -1, extend = false) {
    if (listed.length === 0) return;
    const i = listed.findIndex((p) => p.id === activeId);
    const next = listed[Math.max(0, Math.min(listed.length - 1, i < 0 ? 0 : i + dir))];
    if (extend) {
      if (!selection.includes(next.id)) selection = [...selection, next.id];
      activeId = next.id;
    } else select(next.id);
  }

  function nextTodo() {
    if (todo.length === 0) return toast("Every ply has a confirmed 0° reference.");
    const order = plies.map((p) => p.id);
    const cur = activeId != null ? order.indexOf(activeId) : -1;
    const after = todo.find((p) => order.indexOf(p.id) > cur) ?? todo[0];
    select(after.id);
  }

  async function pick(pick: RefPick) {
    const ids = pick.kind === "edge" || pick.kind === "points" ? (activeId != null ? [activeId] : []) : targetIds;
    if (!backend || ids.length === 0) return;
    const wasTodo = ids.length === 1 && active?.status !== "ok";
    const ok = await run(() => backend!.setReference(ids, pick), ids.length > 1 ? `${pickLabel(pick)} on ${ids.length} plies` : undefined);
    if (ok && autoAdvance && wasTodo && pick.kind !== "rotate" && todo.length > 0) nextTodo();
  }

  const setVariants = (vs: Variant[]) => backend && run(() => backend!.setVariants(targetIds, vs));
  const setSplit = (i: number, split: Split | null) => backend && active && run(() => backend!.setSplit(active!.id, i, split));
  async function autoSplit() {
    if (!backend || !view) return;
    const before = view.too_wide;
    await run(() => backend!.autoSplit(), `Split ${before} angle${before === 1 ? "" : "s"} wider than the roll. Check the cuts in the Plies view.`);
  }
  const setCosmetic = (on: boolean) => backend && run(() => backend!.setCosmetic(targetIds, on));
  const setMirrored = (on: boolean) => backend && run(() => backend!.setMirrored(targetIds, on));
  const rename = (name: string) => backend && activeId != null && run(() => backend!.rename(activeId!, name));

  async function removeSelected() {
    if (!backend || targetIds.length === 0) return;
    const ids = [...targetIds];
    const n = ids.length;
    if (!(await backend.confirm(`Remove ${n === 1 ? `"${active?.name}"` : `${n} plies`} from the project? (Undo brings ${n === 1 ? "it" : "them"} back.)`, "Remove"))) return;
    selection = [];
    activeId = null;
    await run(() => backend!.remove(ids), `Removed ${n} ${n === 1 ? "ply" : "plies"}`);
  }

  function reportImport(r: ImportReport, verb = "Imported") {
    const parts = r.added || verb === "Imported" ? [`${r.added} new`] : [];
    if (r.rescaled) parts.push(`${r.rescaled} rescaled`);
    if (r.changed) parts.push(`${r.changed} changed (check 0°)`);
    if (r.unchanged) parts.push(`${r.unchanged} unchanged`);
    toast(`${verb}: ${parts.join(", ") || "nothing to re-read"}`);
    for (const w of r.warnings.slice(0, 6)) toast(w, "error");
    if (r.warnings.length > 6) toast(`…and ${r.warnings.length - 6} more warnings`, "error");
    if (view?.import.units === "auto" && r.warnings.some((w) => w.includes("$INSUNITS"))) {
      toast("Wrong size? Set the units in Import settings (next to Reload files).");
    }
  }

  async function openImportSettings() {
    if (!backend) return;
    showImport = true;
    sources = null;
    try {
      sources = await backend.importSources();
    } catch (e) {
      sources = [];
      toast(String(e), "error");
    }
  }

  async function applyImport(s: ImportSettings): Promise<boolean> {
    if (!backend) return false;
    try {
      const { view: v, report } = await backend.setImport(s);
      show(v);
      if (plies.length) reportImport(report, "Re-read");
      else toast("Import settings saved");
      return true;
    } catch (e) {
      toast(String(e), "error");
      return false;
    }
  }

  const isStep = (p: string) => /\.(step|stp|p21)$/i.test(p);
  function openModels(paths: string[]) {
    opened = [...new Set([...opened, ...paths])];
    modelPath = paths[0];
    mode = "model";
  }
  /** Adds faces of the model as a ply, or gives ply `id` their outline. */
  async function addStepPly(faces: number[], inside: boolean, name: string, id: number | null): Promise<boolean> {
    if (!backend || !modelShown) return false;
    const before = new Set(plies.map((p) => p.id));
    if (!(await run(() => backend!.addStepPly(modelShown!, faces, inside, name, id)))) return false;
    const ply = plies.find((p) => (id == null ? !before.has(p.id) : p.id === id));
    if (!ply) return true;
    select(ply.id);
    toast(id == null ? `Added ${ply.name}. Set its 0° and angles in the Plies view.` : `${ply.name} has the new outline. Check its 0° in the Plies view.`);
    return true;
  }

  async function importFiles(paths?: string[]) {
    if (!backend) return;
    const all = paths ?? (await backend.pickImportFiles());
    const steps = all.filter(isStep);
    if (steps.length) openModels(steps);
    const files = all.filter((p) => !isStep(p));
    if (files.length === 0) return;
    const before = new Set(plies.map((p) => p.id));
    try {
      const { view: v, report } = await backend.importDxf(files);
      show(v);
      const added = v.plies.filter((p) => !before.has(p.id));
      if (added.length) {
        selection = [added[0].id];
        activeId = added[0].id;
      }
      reportImport(report);
    } catch (e) {
      toast(String(e), "error");
    }
  }

  async function reload() {
    if (!backend) return;
    try {
      const { view: v, report } = await backend.reload();
      show(v);
      modelSeq++;
      reportImport(report);
    } catch (e) {
      toast(String(e), "error");
    }
  }

  async function guardUnsaved(): Promise<boolean> {
    return !view?.dirty || (await backend!.confirm("The project has unsaved changes. Discard them?", "Discard"));
  }

  async function newProject() {
    if (!backend || !(await guardUnsaved())) return;
    selection = [];
    activeId = null;
    live = null;
    queue = [];
    opened = [];
    if (mode === "model") mode = "plies";
    await run(() => backend!.newProject());
  }

  async function openProject() {
    if (!backend || !(await guardUnsaved())) return;
    const path = await backend.pickProjectToOpen();
    if (!path) return;
    selection = [];
    activeId = null;
    live = null;
    queue = [];
    opened = [];
    if (mode === "model") mode = "plies";
    await run(() => backend!.openProject(path), "Project opened");
  }

  // ---- layup order
  /** The last layup change on its way to the backend, so saving can wait for it. */
  let layupSave: Promise<unknown> = Promise.resolve();
  function layupCall(f: () => Promise<AppView>, success?: string): Promise<boolean> {
    const p = run(f, success);
    layupSave = p;
    return p;
  }
  const setLayup = (kit: string | null, steps: LayupStep[], notes: string) => layupCall(() => backend!.setLayup(kit, steps, notes));
  const confirmLayup = (kit: string | null, on: boolean) =>
    layupCall(() => backend!.confirmLayup(kit, on), on ? `Layup order of ${kit == null ? "the plies without a kit" : `kit ${kit}`} confirmed` : undefined);
  /** Leaves a layup field being typed in, so its text is kept. */
  function commitField() {
    if (mode === "layup") (document.activeElement as HTMLElement | null)?.blur?.();
  }

  async function save(as = false) {
    if (!backend || !view) return;
    commitField();
    await layupSave;
    let path: string | null = null;
    if (as || !view.path) {
      path = await backend.pickProjectToSave(`${view.name || "project"}.plyroll`);
      if (!path) return;
    }
    await run(() => backend!.saveProject(path), "Saved");
  }

  // ---- nesting and materials ------------------------------------------------

  // Plain copies: view data are $state proxies, which structuredClone and IPC do not like.
  const setJob = (job: JobSettings) => backend && run(() => backend!.setJob($state.snapshot(job) as JobSettings));

  async function libCall(f: () => Promise<LibraryView>, success?: string): Promise<boolean> {
    try {
      library = await f();
      if (success) toast(success);
      return true;
    } catch (e) {
      toast(String(e), "error");
      return false;
    }
  }
  const saveMaterial = (original: string | null, m: Material) => libCall(() => backend!.saveMaterial(original, $state.snapshot(m) as Material), original ? "Material saved" : `Added ${m.name}`);
  async function deleteMaterial(name: string) {
    if (!(await backend!.confirm(`Delete "${name}" from the material library? Projects that use it keep their own copy.`, "Delete"))) return false;
    return libCall(() => backend!.deleteMaterial(name), `Deleted ${name}`);
  }
  async function importMaterials() {
    const path = await backend!.pickMaterialsFile();
    if (path) await libCall(() => backend!.importMaterials(path), "Materials imported");
  }
  async function rollCall(f: () => Promise<RollsView>, success?: string): Promise<boolean> {
    try {
      rolls = await f();
      if (success) toast(success);
      return true;
    } catch (e) {
      toast(String(e), "error");
      return false;
    }
  }
  const saveRoll = (original: string | null, r: Roll) => rollCall(() => backend!.saveRoll(original, $state.snapshot(r) as Roll), original ? "Roll saved" : `Added roll ${r.id}`);
  async function deleteRoll(id: string) {
    if (!(await backend!.confirm(`Delete roll "${id}" and its booking history from the inventory?`, "Delete"))) return false;
    return rollCall(() => backend!.deleteRoll(id), `Deleted roll ${id}`);
  }
  function useRoll(id: string) {
    const r = rolls.rolls.find((x) => x.id === id);
    if (!view || !r) return;
    showRolls = false;
    setRoll(r.material, id);
  }
  /** Picks the roll one of the project's materials is cut from. */
  function setRoll(material: string, id: string | null) {
    if (!view) return;
    const job = view.job;
    if (job.material?.name === material) setJob({ ...job, roll: id });
    else setJob({ ...job, more_materials: job.more_materials?.map((x) => (x.material.name === material ? { ...x, roll: id } : x)) });
  }
  const current = () => nest?.material?.name ?? "";
  const bookRoll = () => rollCall(() => backend!.bookRoll(current()), "Booked on the roll");
  async function unbookRoll() {
    if (!(await backend!.confirm("Take this nest's booking back? Its length goes back on the roll.", "Take back"))) return;
    await rollCall(() => backend!.unbookRoll(current()), "Booking taken back");
  }

  /** Puts a material in place of the one in view, or updates the project's copy of it. */
  async function useMaterial(m: Material) {
    if (!view) return;
    showMaterials = false;
    const name = materialNames.includes(m.name) ? m.name : (nest?.material?.name ?? null);
    if (await run(() => backend!.replaceMaterial(name, $state.snapshot(m) as Material))) matSel = m.name;
  }
  async function addMaterial(m: Material) {
    showMaterials = false;
    if (await run(() => backend!.addMaterial($state.snapshot(m) as Material), `Added ${m.name}. Choose the angles cut from it in the Plies view.`)) matSel = m.name;
  }
  const removeMaterial = (name: string) => run(() => backend!.removeMaterial(name), `Removed ${name} from the project`);
  const setPlyMaterial = (name: string) => backend && run(() => backend!.setPlyMaterial([...targetIds], name));

  /** Nests materials one after another. */
  async function startAll(names: string[]) {
    if (live || !names.length) return;
    queue = names.slice(1);
    matSel = names[0];
    if (!(await startNest())) queue = [];
  }

  /** Nests the material in view; false when it did not start. */
  async function startNest(keepLocked = false): Promise<boolean> {
    if (!backend || live) return false;
    // Nesting everything again replaces the layout, hand edits and locks included.
    const r = nest?.result;
    if (!keepLocked && r && r.fresh && (r.run.edits > 0 || r.locked.length > 0)) {
      const what = [r.run.edits ? `${r.run.edits} hand edit${r.run.edits === 1 ? "" : "s"}` : "", r.locked.length ? `${r.locked.length} locked pl${r.locked.length === 1 ? "y" : "ies"}` : ""]
        .filter(Boolean)
        .join(" and ");
      if (!(await backend.confirm(`Nesting again replaces this layout with its ${what}. Locked plies are not kept in place${r.locked.length && !r.sections.length ? " (Nest the unlocked plies keeps them)" : ""}.`, "Nest everything again"))) return false;
    }
    try {
      const s = await backend.startNest(current(), keepLocked);
      live = { run: s.run, time_s: s.time_s, shapes: s.shapes, placements: null, length: null, density: null, elapsed: 0, phase: "start", stopping: false, sections: [], section: null };
      const early = earlyDone.get(s.run);
      if (early) nestDone(early);
      return true;
    } catch (e) {
      toast(String(e), "error");
      return false;
    }
  }
  async function stopNest() {
    if (!backend) return;
    queue = [];
    if (live) live.stopping = true;
    await backend.stopNest();
  }
  async function nestDone(d: NestDone) {
    if (!live || live.run !== d.run) {
      earlyDone.set(d.run, d);
      return;
    }
    const name = live.shapes.material.name;
    live = null;
    earlyDone.clear();
    show(await backend!.state());
    const on = materialNames.length > 1 ? `${name}: ` : "";
    const done = view?.nests.find((n) => n.material?.name === name)?.result;
    if (d.error) toast(`${on}Nesting failed: ${d.error}`, "error");
    else if (done) {
      const r = done.summary;
      toast(`${on}${d.stopped ? "Stopped" : "Done"}: ${r.used_length_mm.toFixed(1)} mm, ${(100 * r.utilization_of_usable_area).toFixed(1)}% of usable area${r.verification.ok ? "" : " — FAILED verification"}`, r.verification.ok ? "info" : "error");
    }
    if (queue.length) startAll([...queue]);
  }
  async function exportResult() {
    if (!backend) return;
    // Start next to the project file, where the cut files usually belong.
    const projectDir = view?.path ? view.path.replace(/[\\/][^\\/]*$/, "") : undefined;
    const dir = await backend.pickFolder(projectDir || undefined);
    if (!dir) return;
    try {
      const files = await backend.exportResult(dir);
      // The ply drawings folder as one entry, not a name per ply.
      const inFolder = (f: string) => /[\\/]ply-drawings[\\/][^\\/]*$/.test(f);
      const inDir = (f: string) => f.slice(dir.replace(/[\\/]$/, "").length + 1);
      const names = files.filter((f) => !inFolder(f)).map(inDir);
      const drawn = files.filter(inFolder).length;
      if (names.includes("materials.csv")) {
        const folders = [...new Set(names.filter((n) => /[\\/]/.test(n)).map((n) => n.split(/[\\/]/)[0]))];
        toast(`Wrote ${[...folders.map((x) => `${x}/`), ...names.filter((n) => !/[\\/]/.test(n))].join(", ")} to ${dir}`);
        return;
      }
      if (drawn) names.push(`ply-drawings/ (${drawn} drawings)`);
      toast(`Wrote ${names.join(", ")} to ${dir}`);
    } catch (e) {
      toast(String(e), "error");
    }
  }

  // In the Nest view, undo and redo act on hand edits of the layout first, while
  // the layout can be edited (current, no nest running, not booked); otherwise on the project.
  const layoutEditable = $derived.by(() => {
    const r = nest?.result;
    if (mode !== "nest" || !r || !r.fresh || live || view?.running != null) return false;
    return !rolls.rolls.some((x) => x.usage?.some((u) => u.result === r.key));
  });
  const editUndo = $derived(layoutEditable && !!nest?.can_undo_edit);
  const editRedo = $derived(layoutEditable && !!nest?.can_redo_edit);
  const undoEdit = (redo: boolean) => backend && run(() => backend!.undoEdit(current(), redo));
  const undo = () => backend && (editUndo ? undoEdit(false) : view?.can_undo && run(() => backend!.undo()));
  const redo = () => backend && (editRedo ? undoEdit(true) : view?.can_redo && run(() => backend!.redo()));
  const editResult = (e: Edit) => run(() => backend!.editResult(current(), e));

  /** [ / Q turn clockwise, ] / E counter-clockwise; by key so it works on any layout. */
  function turnDir(e: KeyboardEvent): -1 | 0 | 1 {
    if (e.altKey && !["[", "]"].includes(e.key)) return 0;
    if (["[", "{", "q", "Q"].includes(e.key) || e.code === "BracketLeft") return -1;
    if (["]", "}", "e", "E"].includes(e.key) || e.code === "BracketRight") return 1;
    return 0;
  }

  // Preview the first ply angle when moving to another ply (indices differ per ply).
  let previewFor = -1;
  $effect(() => {
    if (activeId != null && activeId !== previewFor) {
      previewFor = activeId;
      if (preview >= 0) preview = 0;
      splitting = null;
    }
  });
  // Close the split view when its angle goes away or cannot be measured.
  $effect(() => {
    if (splitting != null && (!active || !active.fit[splitting] || mode !== "plies")) splitting = null;
  });

  function onkeydown(e: KeyboardEvent) {
    const mod = e.metaKey || e.ctrlKey;
    const t = e.target as HTMLElement;
    const typing = t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT";
    if (mod) {
      const k = e.key.toLowerCase();
      const map: Record<string, () => void> = {
        "1": () => (commitField(), (mode = "plies")),
        "2": () => (commitField(), (mode = "nest")),
        "3": () => (mode = "layup"),
        "4": () => (commitField(), models.length ? (mode = "model") : importFiles()),
        s: () => save(e.shiftKey),
        o: openProject,
        i: () => importFiles(),
        n: newProject,
        z: () => (e.shiftKey ? redo() : undo()),
        y: redo,
        a: () => {
          if (typing || mode !== "plies") return;
          selection = listed.map((p) => p.id);
        },
      };
      if (map[k] && !(typing && (k === "z" || k === "y" || k === "a"))) {
        e.preventDefault();
        map[k]();
      }
      return;
    }
    if (typing || !active || mode !== "plies" || showMaterials || showImport || showRolls || splitting != null) {
      if (e.key === "Escape" && showHelp) showHelp = false;
      return;
    }
    const rules: Record<string, RefPick> = {
      x: { kind: "drawing-x" },
      y: { kind: "drawing-y" },
      l: { kind: "longest-edge" },
      b: { kind: "bounding-box" },
      f: { kind: "layer" },
    };
    const k = e.key.toLowerCase();
    if (rules[k] && !e.altKey) {
      e.preventDefault();
      pick(rules[k]);
    } else if (turnDir(e) !== 0) {
      e.preventDefault();
      pick({ kind: "rotate", delta: turnDir(e) * (e.shiftKey ? 15 : 1) });
    } else if (e.key === "Enter") {
      e.preventDefault();
      if (targetIds.some((id) => plies.find((p) => p.id === id)?.status === "check")) pick({ kind: "confirm" });
      else nextTodo();
    } else if (k === "p") {
      pointsMode = !pointsMode;
    } else if (k === "n") {
      nextTodo();
    } else if (e.key === "Escape") {
      if (showHelp) showHelp = false;
      else if (pointsMode) pointsMode = false;
      else if (activeId != null) selection = [activeId];
    } else if (e.key === "ArrowRight" || e.key === "ArrowDown") {
      e.preventDefault();
      step(1, e.shiftKey);
    } else if (e.key === "ArrowLeft" || e.key === "ArrowUp") {
      e.preventDefault();
      step(-1, e.shiftKey);
    } else if (e.key === "Backspace" || e.key === "Delete") {
      e.preventDefault();
      removeSelected();
    } else if (/^[1-9]$/.test(e.key)) {
      const i = Number(e.key) - 1;
      if (i < active.variants.length) preview = i;
    } else if (e.key === "0") {
      preview = active.variants.length > 1 ? -2 : -1;
    } else if (e.key === "?") {
      showHelp = !showHelp;
    } else if (k === "v") {
      editor?.fit();
    }
  }

  onMount(() => {
    let unlisten: (() => void) | undefined;
    let unlistenNest: (() => void) | undefined;
    (async () => {
      backend = await createBackend();
      show(await backend.state());
      library = await backend.library();
      rolls = await backend.rolls();
      unlistenNest = await backend.onNest({
        progress: (p) => {
          if (!live || live.run !== p.run) return;
          live.length = p.length;
          live.density = p.density;
          live.elapsed = p.elapsed;
          live.phase = p.phase;
          live.section = p.section;
          if (p.placements) live.placements = p.placements;
          if (p.sections) live.sections = p.sections;
        },
        done: nestDone,
      });
      unlisten = await backend.onFileDrop((paths) => {
        const dxf = paths.filter((p) => /\.dxf$/i.test(p) || isStep(p));
        const proj = paths.find((p) => /\.plyroll$/i.test(p));
        if (dxf.length) importFiles(dxf);
        else if (proj)
          guardUnsaved().then((ok) => {
            if (ok) {
              selection = [];
              activeId = null;
              run(() => backend!.openProject(proj), "Project opened");
            }
          });
        else toast("Drop DXF files, STEP models or a .plyroll project", "error");
      });
      await backend.onCloseRequested(() => !!view?.dirty);
    })();
    return () => {
      unlisten?.();
      unlistenNest?.();
    };
  });
</script>

<svelte:window {onkeydown} />

<div class="app">
  <header>
    <div class="brand">PlyRoll</div>
    <div class="tabs" role="tablist">
      {#if models.length}
        <button role="tab" aria-selected={mode === "model"} class:on={mode === "model"} onclick={() => (mode = "model")} title="Pick plies on the 3D model (⌘4)">3D</button>
      {/if}
      <button role="tab" aria-selected={mode === "plies"} class:on={mode === "plies"} onclick={() => (mode = "plies")} title="Plies and 0° references (⌘1)">Plies</button>
      <button role="tab" aria-selected={mode === "nest"} class:on={mode === "nest"} onclick={() => (mode = "nest")} title="Material, nesting and cut files (⌘2)"
        >Nest{#if live}<span class="pulse" title="Nesting"></span>{:else if view?.nests.some((n) => n.used && n.result && !n.result.fresh)}<span class="stale-dot" title="Result out of date"></span>{/if}</button
      >
      <button role="tab" aria-selected={mode === "layup"} class:on={mode === "layup"} onclick={() => (mode = "layup")} title="Layup order and plybook (⌘3)"
        >Layup{#if view?.layups.some((l) => l.status === "check")}<span class="stale-dot" title="A layup order needs a check"></span>{/if}</button
      >
    </div>
    <div class="group">
      <button onclick={newProject} title="New project (⌘N)">New</button>
      <button onclick={openProject} title="Open project (⌘O)">Open…</button>
      <button onclick={() => save(false)} title="Save (⌘S, ⇧⌘S = Save as)">Save</button>
    </div>
    <div class="group">
      <button class="primary" onclick={() => importFiles()} title="Import DXF drawings or STEP models (⌘I) — or drop them on the window">Import…</button>
      <button onclick={reload} disabled={!plies.length} title="Re-read every DXF and STEP file; 0° references are kept, changed outlines are flagged">Reload files</button>
      <button onclick={openImportSettings} title="Units and gap tolerances for reading DXFs">Import settings…</button>
    </div>
    <div class="group">
      <button onclick={undo} disabled={!view?.can_undo && !editUndo} title={editUndo ? "Undo the last layout edit (⌘Z)" : "Undo (⌘Z)"}>Undo</button>
      <button onclick={redo} disabled={!view?.can_redo && !editRedo} title={editRedo ? "Redo the layout edit (⇧⌘Z)" : "Redo (⇧⌘Z)"}>Redo</button>
    </div>
    <div class="title">
      {view?.name ?? ""}{#if view?.dirty}<span class="dirty" title="Unsaved changes">•</span>{/if}
      {#if backend?.kind === "mock"}<span class="mock">browser preview — nothing is saved</span>{/if}
    </div>
    {#if view && view.too_wide > 0}
      <button class="wide" onclick={autoSplit} title="These angles are wider than the roll. Cuts each one along the fibre into as few pieces as fit.">
        Split {view.too_wide} too wide
      </button>
    {/if}
    {#if plies.length}
      <button class="ready" class:ok={view?.ready.ok} title={view?.ready.message} onclick={() => ((mode = "plies"), nextTodo())}>
        {#if view?.ready.ok}Ready to nest{:else if todo.length}{todo.length} of {plies.length} need 0°{:else}Not ready{/if}
      </button>
    {/if}
    <button class="icon" onclick={() => (showHelp = !showHelp)} title="Keyboard shortcuts (?)">?</button>
  </header>

  {#if !view}
    <div class="empty"><p>Loading…</p></div>
  {:else if mode === "model" && modelShown && backend}
    {#await import("./lib/ModelView.svelte")}
      <div class="empty"><p>Loading…</p></div>
    {:then { default: ModelView }}
      <ModelView
        {view}
        {backend}
        paths={models}
        path={modelShown}
        seq={modelSeq}
        active={activeId}
        keys={!showMaterials && !showImport && !showRolls && !showHelp}
        onpath={(p) => (modelPath = p)}
        onopen={() => importFiles()}
        onadd={addStepPly}
        onply={(id, open) => (select(id), open && (mode = "plies"))}
        onfail={(m) => toast(m, "error")}
      />
    {/await}
  {:else if plies.length === 0}
    <div class="empty">
      <div class="drop">
        <h1>Set the fibre direction of every ply</h1>
        <p>Import the DXF outlines exported from CAD, or a STEP model and pick the faces of each ply. Then mark which way 0° runs on each shape and list the ply angles you need.</p>
        <button class="primary big" onclick={() => importFiles()}>Import DXF or STEP files…</button>
        <p class="hint">or drop files here · <button class="link" onclick={openProject}>open a project</button></p>
      </div>
    </div>
  {:else if mode === "nest" && nest}
    <NestView
      {view}
      {nest}
      queued={queue}
      {library}
      {live}
      onjob={setJob}
      onselect={(name) => (matSel = name)}
      onmaterial={useMaterial}
      onadd={addMaterial}
      onremove={removeMaterial}
      onroll={(id) => setRoll(current(), id)}
      onstart={startNest}
      onstartall={startAll}
      onstop={stopNest}
      onexport={exportResult}
      onmanage={() => (showMaterials = true)}
      onaddmaterial={(m) => saveMaterial(null, m)}
      onplies={() => (mode = "plies")}
      onautosplit={autoSplit}
      {rolls}
      onmanagerolls={() => (showRolls = true)}
      onbook={bookRoll}
      onunbook={unbookRoll}
      onedit={editResult}
      onundoedit={undoEdit}
      onlayup={() => (mode = "layup")}
      keys={!showMaterials && !showImport && !showRolls && !showHelp}
    />
  {:else if mode === "layup"}
    <LayupView {view} onsave={setLayup} onconfirm={confirmLayup} onjob={setJob} onplies={() => (mode = "plies")} keys={!showMaterials && !showImport && !showRolls && !showHelp} />
  {:else}
    <main>
      <nav class="list">
        <div class="filters" role="tablist">
          <button role="tab" aria-selected={filter === "all"} class:on={filter === "all"} onclick={() => (filter = "all")}>All {plies.length}</button>
          <button role="tab" aria-selected={filter === "todo"} class:on={filter === "todo"} onclick={() => (filter = "todo")}>To do {todo.length}</button>
          <label class="adv" title="After setting 0° on a ply that needed it, jump to the next one"><input type="checkbox" bind:checked={autoAdvance} /> auto-next</label>
        </div>
        <div class="grid">
          {#each listed as p (p.id)}
            <Thumb
              ply={p}
              selected={selection.includes(p.id)}
              active={p.id === activeId && selection.length > 1}
              onselect={(e) => select(p.id, e.shiftKey ? "range" : e.metaKey || e.ctrlKey ? "toggle" : "replace")}
            />
          {:else}
            <p class="hint pad">Nothing left to do: every ply has a confirmed 0° reference.</p>
          {/each}
        </div>
      </nav>

      <section class="stage">
        {#if active}
          <div class="stage-bar">
            <b>{active.name}</b>
            <span class="chips">
              <span class="muted">Show fibre:</span>
              <button class:on={preview === -1} onclick={() => (preview = -1)}>0° axis only</button>
              {#each active.variants as v, i}
                <button class:on={preview === i} onclick={() => (preview = i)}>
                  <span class="swatch" style="background:{angleColor(v.angle_deg)}"></span>{variantLabel(v)}
                </button>
              {/each}
              {#if active.variants.length > 1}
                <button class:on={preview === -2} onclick={() => (preview = -2)}>All</button>
              {/if}
            </span>
            <span class="spacer"></span>
            {#if pointsMode}<span class="mode">Two-point mode · Esc to cancel</span>{/if}
            {#if splitting == null}<button onclick={() => editor?.fit()} title="Fit to view (V, or double-click)">Fit</button>{/if}
          </div>
          <div class="canvas">
            {#if splitting != null && active.fit[splitting]}
              <SplitView ply={active} vi={splitting} fit={active.fit[splitting]!} onsplit={(s) => setSplit(splitting!, s)} onclose={() => (splitting = null)} />
            {:else}
              <Editor bind:this={editor} ply={active} {pointsMode} {preview} onpick={pick} onpointsdone={() => (pointsMode = false)} />
            {/if}
            {#if active.status === "unset" && !pointsMode && splitting == null}
              <div class="banner">Click an edge that runs along <b>0°</b> · or press <kbd>X</kbd> <kbd>Y</kbd> <kbd>L</kbd> <kbd>B</kbd>{active.layer_ref_deg != null ? " F" : ""} · <kbd>P</kbd> for two points</div>
            {/if}
          </div>
        {/if}
      </section>

      {#if active}
        <Inspector
          {active}
          selected={selectedPlies.length ? selectedPlies : [active]}
          materials={materialNames}
          onmaterial={setPlyMaterial}
          {pointsMode}
          onpick={pick}
          ontogglepoints={() => (pointsMode = !pointsMode)}
          onvariants={setVariants}
          onsplit={(i) => (splitting = splitting === i ? null : i)}
          {splitting}
          oncosmetic={setCosmetic}
          onmirrored={setMirrored}
          onrename={rename}
          onremove={removeSelected}
        />
      {/if}
    </main>
  {/if}

  {#if showMaterials && view}
    <MaterialDialog
      {library}
      current={nest?.material?.name ?? null}
      names={materialNames}
      onsave={saveMaterial}
      ondelete={deleteMaterial}
      onimport={importMaterials}
      onuse={useMaterial}
      onadd={addMaterial}
      onclose={() => (showMaterials = false)}
    />
  {/if}

  {#if showRolls && view}
    <RollsDialog
      {rolls}
      {library}
      material={nest?.material?.name ?? null}
      materials={materialNames}
      current={nest?.roll ?? null}
      onsave={saveRoll}
      ondelete={deleteRoll}
      onuse={useRoll}
      onclose={() => (showRolls = false)}
    />
  {/if}

  {#if showImport && view}
    <ImportDialog settings={view.import} {sources} plyCount={plies.length} onapply={applyImport} onclose={() => (showImport = false)} />
  {/if}

  {#if showHelp}
    <div class="help" role="dialog" aria-label="Keyboard shortcuts">
      <h3>Keyboard</h3>
      <dl>
        <dt>click edge</dt><dd>that edge is 0°</dd>
        <dt>P</dt><dd>two-point mode (snaps to corners)</dd>
        <dt>X / Y</dt><dd>0° along drawing X / Y</dd>
        <dt>L / B / F</dt><dd>longest edge / bounding box / fibre layer</dd>
        <dt>[ ] or Q E</dt><dd>turn 0° by −1° / +1° (with ⇧: 15°)</dd>
        <dt>↵</dt><dd>confirm 0°, or go to the next ply to do</dd>
        <dt>N</dt><dd>next ply that needs 0°</dd>
        <dt>← → ↑ ↓</dt><dd>previous / next ply (⇧ extends the selection)</dd>
        <dt>⌘-click, ⇧-click</dt><dd>multi-select; rules then apply to all</dd>
        <dt>1–9 / 0</dt><dd>preview ply angle n / all</dd>
        <dt>V, double-click</dt><dd>fit view · wheel zooms · drag pans</dd>
        <dt>⌫</dt><dd>remove selected plies</dd>
        <dt>⌘Z / ⇧⌘Z</dt><dd>undo / redo (in Nest: layout edits first)</dd>
        <dt>⌘1 / ⌘2 / ⌘3</dt><dd>plies / nest / layup</dd>
      </dl>
      <h3>Nest: editing the layout</h3>
      <dl>
        <dt>click, ⇧-click</dt><dd>select a ply / add to the selection</dd>
        <dt>drag a ply</dt><dd>move the selection (drag empty roll pans)</dd>
        <dt>← → ↑ ↓</dt><dd>nudge 1 mm (⇧ 10 mm, ⌥ 0.1 mm)</dd>
        <dt>R / ⇧R</dt><dd>turn 180° (90° on swappable twill)</dd>
        <dt>[ ]</dt><dd>fine turn within the fibre tolerance</dd>
        <dt>L</dt><dd>lock / unlock</dd>
        <dt>Esc</dt><dd>clear the selection</dd>
      </dl>
      <h3>Layup</h3>
      <dl>
        <dt>drag rows</dt><dd>change the order</dd>
        <dt>click, ⇧-, ⌘-click</dt><dd>select one / a range / add</dd>
        <dt>↑ ↓ · ⌥↑ ⌥↓</dt><dd>go to a row · move the selection</dd>
        <dt>⌫</dt><dd>remove selected instructions</dd>
      </dl>
      <p class="hint">With plies locked on a Mixed nest, <b>Nest the unlocked plies</b> keeps them in place and nests the rest on the roll after the last of them.</p>
      <button onclick={() => (showHelp = false)}>Close</button>
    </div>
  {/if}

  <div class="toasts" aria-live="polite">
    {#each toasts as t (t.id)}
      <div class="toast {t.kind}">{t.text}</div>
    {/each}
  </div>
</div>

<style>
  .app {
    height: 100vh;
    display: grid;
    grid-template-rows: auto 1fr;
    /* A wide header wraps instead of widening the page. */
    grid-template-columns: minmax(0, 1fr);
  }
  header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--line);
    background: var(--panel);
  }
  .tabs {
    display: flex;
    gap: 2px;
    background: var(--bg);
    border-radius: 7px;
    padding: 2px;
  }
  .tabs button {
    border: none;
    background: transparent;
    padding: 4px 12px;
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .tabs button.on {
    background: var(--panel);
    box-shadow: 0 1px 3px rgb(0 0 0 / 0.12);
    font-weight: 600;
  }
  .pulse,
  .stale-dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--accent);
  }
  .pulse {
    animation: pulse 1s ease-in-out infinite alternate;
  }
  .stale-dot {
    background: var(--warn);
  }
  @keyframes pulse {
    from {
      opacity: 1;
    }
    to {
      opacity: 0.25;
    }
  }
  .brand {
    font-weight: 700;
    letter-spacing: 0.02em;
    margin-right: 6px;
  }
  .group {
    display: flex;
    gap: 4px;
  }
  .title {
    flex: 1;
    min-width: 0;
    text-align: center;
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .dirty {
    color: var(--accent);
    margin-left: 4px;
  }
  .mock {
    margin-left: 10px;
    font-size: 11px;
    background: var(--warn-soft);
    color: var(--ink);
    padding: 2px 6px;
    border-radius: 4px;
  }
  .ready {
    background: var(--warn-soft);
    border-color: transparent;
  }
  .ready.ok {
    background: var(--ok-soft);
  }
  main {
    display: grid;
    grid-template-columns: 300px 1fr 330px;
    min-height: 0;
  }
  .list {
    display: flex;
    flex-direction: column;
    min-height: 0;
    border-right: 1px solid var(--line);
    background: var(--bg);
  }
  .filters {
    display: flex;
    gap: 4px;
    align-items: center;
    padding: 8px;
    border-bottom: 1px solid var(--line);
  }
  .filters button.on {
    background: var(--ink);
    color: var(--bg);
    border-color: var(--ink);
  }
  .adv {
    margin-left: auto;
    font-size: 12px;
    color: var(--muted);
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .grid {
    overflow-y: auto;
    padding: 8px;
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 8px;
    align-content: start;
  }
  .pad {
    grid-column: 1 / -1;
    padding: 8px;
  }
  .stage {
    display: grid;
    grid-template-rows: auto 1fr;
    min-width: 0;
    min-height: 0;
  }
  .stage-bar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 10px;
    border-bottom: 1px solid var(--line);
    background: var(--panel);
    min-width: 0;
  }
  .chips {
    display: flex;
    gap: 4px;
    align-items: center;
    overflow-x: auto;
  }
  .chips button {
    font-size: 12px;
    padding: 3px 8px;
    display: flex;
    align-items: center;
    gap: 5px;
    white-space: nowrap;
  }
  .chips button.on {
    border-color: var(--accent);
    background: var(--accent-soft);
  }
  .swatch {
    width: 9px;
    height: 9px;
    border-radius: 2px;
  }
  .muted {
    color: var(--muted);
    font-size: 12px;
    white-space: nowrap;
  }
  .spacer {
    flex: 1;
  }
  .mode {
    font-size: 12px;
    color: var(--accent);
    white-space: nowrap;
  }
  .canvas {
    position: relative;
    min-height: 0;
    background: var(--canvas);
  }
  .banner {
    position: absolute;
    top: 12px;
    left: 50%;
    transform: translateX(-50%);
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 8px;
    padding: 7px 12px;
    font-size: 13px;
    box-shadow: 0 2px 12px rgb(0 0 0 / 0.1);
    pointer-events: none;
    white-space: nowrap;
  }
  .empty {
    display: grid;
    place-items: center;
    background: var(--canvas);
  }
  .drop {
    max-width: 460px;
    text-align: center;
    padding: 36px;
    border: 2px dashed var(--line-strong);
    border-radius: 14px;
    background: var(--panel);
  }
  .drop h1 {
    font-size: 20px;
    margin: 0 0 10px;
  }
  .drop p {
    color: var(--muted);
    line-height: 1.5;
  }
  .big {
    font-size: 15px;
    padding: 9px 18px;
    margin: 8px 0;
  }
  .link {
    border: none;
    background: none;
    color: var(--accent);
    padding: 0;
    text-decoration: underline;
  }
  .hint {
    color: var(--muted);
    font-size: 12px;
  }
  .icon {
    width: 28px;
    padding: 4px 0;
  }
  .help {
    position: fixed;
    right: 16px;
    top: 52px;
    z-index: 20;
    width: 380px;
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 10px;
    padding: 14px 16px;
    box-shadow: 0 8px 30px rgb(0 0 0 / 0.18);
    font-size: 13px;
    max-height: calc(100vh - 70px);
    overflow-y: auto;
  }
  .help h3 {
    margin: 0 0 8px;
  }
  .help dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 5px 12px;
    margin: 0 0 12px;
  }
  .help dt {
    font-weight: 600;
    white-space: nowrap;
  }
  .help dd {
    margin: 0;
    color: var(--muted);
  }
  .toasts {
    position: fixed;
    bottom: 14px;
    left: 50%;
    transform: translateX(-50%);
    display: flex;
    flex-direction: column;
    gap: 6px;
    align-items: center;
    z-index: 30;
    pointer-events: none;
  }
  .toast {
    background: var(--ink);
    color: var(--bg);
    padding: 7px 12px;
    border-radius: 7px;
    font-size: 13px;
    max-width: 640px;
    white-space: pre-wrap;
    box-shadow: 0 4px 16px rgb(0 0 0 / 0.2);
  }
  .toast.error {
    background: var(--bad);
    color: white;
  }
  header button.wide {
    border-color: var(--bad);
    color: var(--bad);
    background: var(--bad-soft);
  }
</style>
