<script lang="ts">
  import { onMount } from "svelte";
  import * as THREE from "three";
  import { OrbitControls } from "three/addons/controls/OrbitControls.js";
  import type { AppView, FlatPattern, ModelData, ModelPly, Refusal } from "./types";
  import type { Backend } from "./backend";
  import { angleColor, fmtAngle, pathD } from "./geo";

  let {
    view,
    backend,
    paths,
    path,
    seq,
    active,
    keys,
    onpath,
    onopen,
    onadd,
    onply,
    onfail,
  }: {
    view: AppView;
    backend: Backend;
    /** STEP files that can be shown. */
    paths: string[];
    path: string;
    /** Goes up when the files were read again. */
    seq: number;
    /** Ply chosen in the project. */
    active: number | null;
    /** False while a dialog is open. */
    keys: boolean;
    onpath: (p: string) => void;
    onopen: () => void;
    /** Adds the faces as a ply, or gives ply `id` their outline. Resolves true when done. */
    onadd: (faces: number[], inside: boolean, name: string, id: number | null) => Promise<boolean>;
    /** Chooses a ply; `open` also goes to its 0° reference. */
    onply: (id: number, open: boolean) => void;
    onfail: (message: string) => void;
  } = $props();

  let model = $state.raw<ModelData | null>(null);
  let error = $state<string | null>(null);
  let onModel = $state.raw<ModelPly[]>([]);
  /** Picked faces; the first one decides the side. */
  let picked = $state<number[]>([]);
  let inside = $state(false);
  let hover = $state<number | null>(null);
  let flat = $state.raw<FlatPattern | null>(null);
  let refusal = $state.raw<Refusal | null>(null);
  let name = $state("");
  let named = false;
  let busy = $state(false);
  /** Side each face was clicked from, for when it becomes the first. */
  const clicked = new Map<number, boolean>();

  let host = $state<HTMLDivElement>();
  let axes = $state<{ l: string; x: number; y: number; z: number }[]>([]);

  const base = (p: string) => p.split(/[\\/]/).pop() ?? p;
  const plies = $derived(onModel.flatMap((m) => view.plies.filter((p) => p.id === m.id).map((p) => ({ ...m, ply: p }))));
  const chosen = $derived(plies.find((p) => p.id === active) ?? null);
  const usable = $derived(model?.faces.filter((f) => !f.reason).length ?? 0);
  const hovered = $derived(hover != null ? model?.faces[hover] : null);

  // ---- scene (plain objects; nothing here is reactive)
  let renderer: THREE.WebGLRenderer | undefined;
  let controls: OrbitControls | undefined;
  const scene = new THREE.Scene();
  const camera = new THREE.PerspectiveCamera(35, 1, 0.1, 1e6);
  const light = new THREE.DirectionalLight(0xffffff, 2.2);
  camera.add(light);
  light.position.set(0.4, 0.7, 1);
  scene.add(camera, new THREE.HemisphereLight(0xffffff, 0x8890a0, 1.6));
  let mesh: THREE.Mesh | undefined;
  /** First and last vertex of each face. */
  let range: [number, number][] = [];
  let parts: THREE.Object3D[] = [];
  let fibres: THREE.Object3D[] = [];
  let arrow: THREE.Object3D[] = [];
  let size = 100;
  const middle = new THREE.Vector3();
  let queued = false;

  function draw() {
    if (queued) return;
    queued = true;
    requestAnimationFrame(() => {
      queued = false;
      if (!renderer) return;
      renderer.render(scene, camera);
      const q = camera.quaternion.clone().invert();
      axes = ["X", "Y", "Z"].map((l, i) => {
        const v = new THREE.Vector3(+(i === 0), +(i === 1), +(i === 2)).applyQuaternion(q);
        return { l, x: v.x, y: -v.y, z: v.z };
      }).sort((a, b) => a.z - b.z);
    });
  }

  const css = (v: string) => new THREE.Color(getComputedStyle(host!).getPropertyValue(v).trim() || "#888");
  function drop(list: THREE.Object3D[]) {
    for (const o of list) {
      scene.remove(o);
      const m = o as THREE.Mesh;
      m.geometry?.dispose();
      (m.material as THREE.Material | undefined)?.dispose();
    }
  }

  function build(m: ModelData) {
    drop(parts);
    const g = new THREE.BufferGeometry();
    g.setAttribute("position", new THREE.BufferAttribute(new Float32Array(m.positions), 3));
    g.setAttribute("normal", new THREE.BufferAttribute(new Float32Array(m.normals), 3));
    g.setAttribute("color", new THREE.BufferAttribute(new Float32Array(m.positions.length), 3));
    g.setIndex(new THREE.BufferAttribute(new Uint32Array(m.index), 1));
    range = m.faces.map((f) => {
      let lo = Infinity;
      let hi = -1;
      for (let i = f.start; i < f.start + f.count; i++) {
        lo = Math.min(lo, m.index[i]);
        hi = Math.max(hi, m.index[i]);
      }
      return [lo, hi];
    });
    mesh = new THREE.Mesh(g, new THREE.MeshStandardMaterial({ vertexColors: true, side: THREE.DoubleSide, roughness: 0.75, metalness: 0, polygonOffset: true, polygonOffsetFactor: 1, polygonOffsetUnits: 1 }));
    const lines: number[] = [];
    for (const e of m.edges) for (let i = 0; i + 5 < e.length; i += 3) lines.push(e[i], e[i + 1], e[i + 2], e[i + 3], e[i + 4], e[i + 5]);
    const lg = new THREE.BufferGeometry();
    lg.setAttribute("position", new THREE.BufferAttribute(new Float32Array(lines), 3));
    const edges = new THREE.LineSegments(lg, new THREE.LineBasicMaterial({ color: css("--ink"), transparent: true, opacity: 0.65 }));
    parts = [mesh, edges];
    scene.add(...parts);
    const box = new THREE.Box3().setFromObject(edges);
    box.getCenter(middle);
    size = Math.max(box.getSize(new THREE.Vector3()).length(), 1e-3);
    camera.near = size / 200;
    camera.far = size * 50;
  }

  function fit(from?: THREE.Vector3) {
    if (!controls) return;
    const dir = from ?? camera.position.clone().sub(controls.target);
    const r = size / 2 / Math.sin(((camera.fov / 2) * Math.PI) / 180) / Math.min(1, camera.aspect);
    controls.target.copy(middle);
    camera.position.copy(middle).addScaledVector(dir.normalize(), r * 1.02);
    camera.updateProjectionMatrix();
    controls.update();
    draw();
  }

  function paint() {
    if (!mesh || !model || !host) return;
    const a = mesh.geometry.getAttribute("color") as THREE.BufferAttribute;
    const plain = css("--model");
    const off = css("--model-off");
    const ply = css("--mark");
    const sel = css("--accent");
    const bad = css("--bad");
    const owned = new Set(plies.flatMap((p) => p.faces));
    const mine = new Set(chosen?.faces ?? []);
    const wrong = new Set(refusal?.faces ?? []);
    model.faces.forEach((f, i) => {
      let c = (f.reason ? off : plain).clone();
      if (owned.has(i)) c.lerp(ply, mine.has(i) ? 0.75 : 0.35);
      if (picked.includes(i)) c = wrong.has(i) ? bad.clone() : sel.clone();
      if (i === hover) c.lerp(f.reason ? bad : sel, 0.35);
      const [lo, hi] = range[i];
      for (let k = lo; k <= hi; k++) a.setXYZ(k, c.r, c.g, c.b);
    });
    a.needsUpdate = true;
    draw();
  }

  function paintFibres() {
    drop(fibres);
    fibres = [];
    if (!host) return;
    for (const p of plies) {
      if (!p.lines.length) continue;
      const g = new THREE.BufferGeometry();
      g.setAttribute("position", new THREE.BufferAttribute(new Float32Array(p.lines), 3));
      const l = new THREE.LineSegments(g, new THREE.LineBasicMaterial({ color: angleColor(0), transparent: true, opacity: p.id === active ? 1 : 0.4 }));
      fibres.push(l);
      scene.add(l);
    }
    draw();
  }

  /** An arrow out of the side the pattern is seen from. */
  function paintArrow() {
    drop(arrow);
    arrow = [];
    const f = model?.faces[picked[0]];
    if (f?.count && model) {
      // The triangle nearest the middle of the face.
      const p = (i: number) => new THREE.Vector3().fromArray(model!.positions, model!.index[i] * 3);
      const c = new THREE.Vector3();
      for (let i = f.start; i < f.start + f.count; i++) c.add(p(i));
      c.divideScalar(f.count);
      let best = { d: Infinity, at: c, n: new THREE.Vector3(0, 0, 1) };
      for (let i = f.start; i < f.start + f.count; i += 3) {
        const [a, b, e] = [p(i), p(i + 1), p(i + 2)];
        const at = a.clone().add(b).add(e).divideScalar(3);
        const d = at.distanceTo(c);
        const n = b.clone().sub(a).cross(e.clone().sub(a));
        if (d < best.d && n.length() > 0) best = { d, at, n: n.normalize() };
      }
      const dir = inside ? best.n.negate() : best.n;
      const part = (g: THREE.BufferGeometry, from: number) => {
        const m = new THREE.Mesh(g, new THREE.MeshBasicMaterial({ color: css("--warn") }));
        m.quaternion.setFromUnitVectors(new THREE.Vector3(0, 1, 0), dir);
        m.position.copy(best.at).addScaledVector(dir, from);
        return m;
      };
      arrow = [part(new THREE.CylinderGeometry(size * 0.004, size * 0.004, size * 0.12, 12), size * 0.06), part(new THREE.ConeGeometry(size * 0.014, size * 0.045, 20), size * 0.14)];
      scene.add(...arrow);
    }
    draw();
  }

  // ---- picking
  const ray = new THREE.Raycaster();
  function hit(e: MouseEvent): { face: number; inside: boolean } | null {
    if (!mesh || !model || !renderer) return null;
    const b = renderer.domElement.getBoundingClientRect();
    ray.setFromCamera(new THREE.Vector2(((e.clientX - b.left) / b.width) * 2 - 1, 1 - ((e.clientY - b.top) / b.height) * 2), camera);
    const h = ray.intersectObject(mesh)[0];
    if (!h?.face || h.faceIndex == null) return null;
    const at = h.faceIndex * 3;
    const face = model.faces.findIndex((f) => at >= f.start && at < f.start + f.count);
    // Triangles run counter-clockwise seen from outside.
    return face < 0 ? null : { face, inside: h.face.normal.dot(ray.ray.direction) > 0 };
  }

  function pickFace(h: { face: number; inside: boolean } | null, more: boolean) {
    if (!h) {
      if (!more) clear();
      return;
    }
    clicked.set(h.face, h.inside);
    if (more && picked.length) {
      if (picked.includes(h.face)) {
        const first = picked[0];
        const next = picked.filter((f) => f !== h.face);
        if (h.face === first && next.length) inside = flat?.inside[1] ?? clicked.get(next[0]) ?? false;
        picked = next;
      } else picked = [...picked, h.face];
    } else {
      picked = [h.face];
      inside = h.inside;
      named = false;
    }
  }

  function clear() {
    picked = [];
    named = false;
  }

  /** Adds the faces that go on smoothly from the picked ones and lie flat. */
  function grow() {
    if (!model) return;
    const set = [...picked];
    for (let i = 0; i < set.length; i++) for (const n of model.faces[set[i]].smooth) if (!set.includes(n) && !model.faces[n].reason) set.push(n);
    if (set.length === picked.length) onfail("No more faces go on smoothly from here.");
    picked = set;
  }
  const canGrow = $derived(!!model && picked.some((i) => model!.faces[i].smooth.some((n) => !picked.includes(n) && !model!.faces[n].reason)));

  let down: { x: number; y: number } | null = null;
  function onpointerup(e: PointerEvent) {
    const still = down && Math.hypot(e.clientX - down.x, e.clientY - down.y) < 4;
    down = null;
    if (still && e.button === 0) pickFace(hit(e), e.shiftKey || e.metaKey || e.ctrlKey);
  }
  function onpointermove(e: PointerEvent) {
    if (e.buttons) return;
    hover = hit(e)?.face ?? null;
  }

  async function add(id: number | null) {
    if (!flat || busy) return;
    busy = true;
    try {
      if (await onadd([...picked], inside, name.trim() || flat.name, id)) clear();
    } finally {
      busy = false;
    }
  }

  function onkeydown(e: KeyboardEvent) {
    const t = e.target as HTMLElement;
    if (!keys || e.metaKey || e.ctrlKey || ["INPUT", "SELECT", "TEXTAREA"].includes(t.tagName)) return;
    if (e.key === "Escape") clear();
    else if (e.key === "Enter" && t.tagName !== "BUTTON") add(null);
    else if (e.key.toLowerCase() === "v") fit();
    else if (e.key.toLowerCase() === "t" && picked.length) inside = !inside;
  }

  // ---- data
  let shown = "";
  $effect(() => {
    const p = path;
    void seq;
    let live = true;
    error = null;
    backend.openModel(p).then(
      (m) => {
        if (!live) return;
        model = m;
        picked = [];
        clicked.clear();
        build(m);
        paint();
        if (shown !== p) fit(new THREE.Vector3(1, -1.4, 0.9));
        shown = p;
      },
      (e) => {
        if (!live) return;
        model = null;
        picked = [];
        drop(parts);
        parts = [];
        error = String(e);
        draw();
      },
    );
    return () => (live = false);
  });
  // Plies change with every edit of the project.
  $effect(() => {
    void view.plies;
    if (!model) return void (onModel = []);
    let live = true;
    backend.modelPlies(path).then(
      (l) => live && (onModel = l),
      () => live && (onModel = []),
    );
    return () => (live = false);
  });
  $effect(() => {
    const faces = [...picked];
    if (!faces.length) {
      flat = null;
      refusal = null;
      return;
    }
    let live = true;
    backend.flattenFaces(path, faces, inside).then(
      (r) => {
        if (!live) return;
        flat = "flat" in r ? r.flat : null;
        refusal = "refused" in r ? r.refused : null;
        if (flat && !named) name = flat.name;
      },
      (e) => live && onfail(String(e)),
    );
    return () => (live = false);
  });
  $effect(() => {
    void [picked, hover, plies, chosen, refusal];
    paint();
  });
  $effect(() => {
    void [plies, active];
    paintFibres();
  });
  $effect(() => {
    void [picked, inside, model];
    paintArrow();
  });

  onMount(() => {
    try {
      renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true });
    } catch {
      error = "The 3D view needs WebGL, which is not available here.";
      return;
    }
    const el = renderer.domElement;
    host!.append(el);
    camera.up.set(0, 0, 1);
    controls = new OrbitControls(camera, el);
    controls.addEventListener("change", draw);
    camera.position.set(1, -1.4, 0.9);
    const ro = new ResizeObserver(() => {
      const { clientWidth: w, clientHeight: h } = host!;
      if (!w || !h) return;
      const first = !camera.userData.sized;
      camera.userData.sized = true;
      renderer!.setPixelRatio(devicePixelRatio);
      renderer!.setSize(w, h);
      camera.aspect = w / h;
      camera.updateProjectionMatrix();
      if (first && model) fit(new THREE.Vector3(1, -1.4, 0.9));
      draw();
    });
    ro.observe(host!);
    const dark = matchMedia("(prefers-color-scheme: dark)");
    const recolor = () => {
      if (model) build(model);
      paint();
    };
    dark.addEventListener("change", recolor);
    return () => {
      ro.disconnect();
      dark.removeEventListener("change", recolor);
      drop([...parts, ...fibres, ...arrow]);
      controls?.dispose();
      renderer?.dispose();
    };
  });

  const box = $derived.by(() => {
    if (!flat) return "0 0 1 1";
    const pad = Math.max(flat.width, flat.height) * 0.06;
    return `${-pad} ${-flat.height - pad} ${flat.width + 2 * pad} ${flat.height + 2 * pad}`;
  });
  const mm = (v: number) => v.toFixed(1).replace(/\.0$/, "");
</script>

<svelte:window {onkeydown} />

<main>
  <aside class="left">
    <section>
      <h3>3D model</h3>
      {#if paths.length > 1}
        <select value={path} onchange={(e) => onpath(e.currentTarget.value)} aria-label="3D model">
          {#each paths as p (p)}<option value={p}>{base(p)}</option>{/each}
        </select>
      {:else}
        <p class="file" title={path}>{base(path)}</p>
      {/if}
      {#if model}
        <p class="hint">{model.faces.length} faces, {usable} lie flat · {model.unit ? `file in ${model.unit}` : "no unit, read as mm"}</p>
      {/if}
      <button onclick={onopen}>Open another STEP…</button>
      {#each model?.warnings ?? [] as w}<p class="note">{w}</p>{/each}
    </section>
    <section class="plies">
      <h3>Plies from this model</h3>
      {#each plies as p (p.id)}
        <button class="ply" class:on={p.id === active} onclick={() => onply(p.id, false)} ondblclick={() => onply(p.id, true)} title={p.ply.note ?? "Double-click opens it in the Plies view"}>
          <b>{p.ply.name}</b>
          <span class="badge {p.ply.status}">{p.faces.length === 0 ? "faces lost" : p.ply.status === "ok" ? `0° ${fmtAngle(p.ply.ref_deg!)}` : p.ply.status === "check" ? "check 0°" : "no 0°"}</span>
        </button>
      {:else}
        <p class="hint">None yet. Click a face of the model.</p>
      {/each}
      {#if chosen}
        <button class="wide" onclick={() => onply(chosen.id, true)}>Set 0° and angles of {chosen.ply.name}…</button>
        {#if chosen.faces.length === 0}<p class="note">{chosen.ply.note ?? "Its faces are no longer in the model."} Pick the new faces, then <b>Use for {chosen.ply.name}</b>.</p>{/if}
      {/if}
      {#if plies.some((p) => p.lines.length)}<p class="hint"><span class="swatch" style="background:{angleColor(0)}"></span> Lines on the model run along 0°.</p>{/if}
    </section>
  </aside>

  <section class="stage">
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div
      class="view"
      bind:this={host}
      class:hot={hovered && !hovered.reason}
      onpointerdown={(e) => (down = { x: e.clientX, y: e.clientY })}
      {onpointerup}
      {onpointermove}
      onpointerleave={() => (hover = null)}
      ondblclick={(e) => hit(e) && grow()}
    ></div>
    <button class="fit" onclick={() => fit()} title="Show the whole model (V)">Fit</button>
    <svg class="axes" viewBox="-34 -34 68 68" aria-hidden="true">
      {#each axes as a (a.l)}
        <line x1="0" y1="0" x2={a.x * 20} y2={a.y * 20} class={a.l} />
        <text x={a.x * 28} y={a.y * 28} class={a.l}>{a.l}</text>
      {/each}
    </svg>
    {#if error}
      <div class="over"><p><b>The model cannot be shown.</b></p><p>{error}</p></div>
    {:else if !model}
      <div class="over"><p>Reading {base(path)}…</p></div>
    {/if}
    <div class="tip">
      {#if hovered?.reason}
        Cannot be a ply: {hovered.reason}.
      {:else if hovered}
        {hovered.kind[0].toUpperCase() + hovered.kind.slice(1)} · {((hovered.area ?? 0) / 100).toFixed(1)} cm² · {model!.bodies[hovered.body]}
      {:else}
        Click a face · ⇧-click adds one · double-click adds all that go on smoothly · drag turns, right-drag moves, scroll zooms
      {/if}
    </div>
  </section>

  <aside class="right">
    {#if picked.length === 0}
      <section>
        <h3>New ply</h3>
        <p class="hint">Pick the faces one ply covers. PlyRoll unrolls them into the flat outline. Faces that bend one way work, alone or joined over an edge. Faces curved in two directions need draping and cannot be used yet.</p>
      </section>
    {:else}
      <section>
        <h3>New ply · {picked.length} face{picked.length === 1 ? "" : "s"}</h3>
        {#if refusal}
          <p class="refused">{refusal.message}</p>
        {:else if flat}
          <svg class="flat" viewBox={box} preserveAspectRatio="xMidYMid meet" role="img" aria-label="Flat outline">
            <g transform="scale(1 -1)">
              <path d={[flat.outline, ...flat.holes].map((p) => pathD(p)).join(" ")} fill-rule="evenodd" />
            </g>
          </svg>
          <p class="dir">→ model {flat.axis}{flat.axis === "Y" ? " (X points out of this face)" : ""}</p>
          <dl>
            <dt>Flat size</dt><dd>{mm(flat.width)} × {mm(flat.height)} mm</dd>
            <dt>Area</dt><dd>{(flat.area / 100).toFixed(1)} cm²</dd>
          </dl>
          {#if flat.cut_open}<p class="note">These faces close on themselves. The pattern is cut open along one line; the ends butt there.</p>{/if}
        {/if}
      </section>
      <section>
        <h3>Side</h3>
        <p class="hint">The pattern is seen from the side of the arrow. That face is up on the cutter.</p>
        <button onclick={() => (inside = !inside)} title="See the pattern from the other side (T)">Turn over</button>
      </section>
      <section class="actions">
        {#if canGrow}<button onclick={grow} title="Double-click a face does the same">Add smooth neighbours</button>{/if}
        <label>Name <input bind:value={name} oninput={() => (named = true)} onkeydown={(e) => e.key === "Enter" && add(null)} /></label>
        <button class="primary" disabled={!flat || busy} onclick={() => add(null)}>Add ply</button>
        {#if chosen}
          <button disabled={!flat || busy} onclick={() => add(chosen.id)} title="Gives {chosen.ply.name} this outline. Its angles and place in the layup stay; its 0° must be checked.">Use for {chosen.ply.name}</button>
        {/if}
        <button onclick={clear}>Clear</button>
      </section>
    {/if}
  </aside>
</main>

<style>
  main {
    --model: #c3cad6;
    --model-off: #dccfb8;
    flex: 1;
    display: grid;
    grid-template-columns: 240px 1fr 270px;
    min-height: 0;
  }
  @media (prefers-color-scheme: dark) {
    main {
      --model: #6f7c91;
      --model-off: #7a6a4d;
    }
  }
  aside {
    background: var(--panel);
    overflow-y: auto;
    min-height: 0;
  }
  .left {
    border-right: 1px solid var(--line);
  }
  .right {
    border-left: 1px solid var(--line);
  }
  section:not(.stage) {
    display: grid;
    gap: 7px;
    padding: 13px 14px;
    border-bottom: 1px solid var(--line);
  }
  h3 {
    margin: 0;
    font-size: 11px;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--muted);
  }
  p {
    margin: 0;
  }
  .file {
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .hint {
    color: var(--muted);
    font-size: 12px;
    line-height: 1.4;
  }
  .note {
    font-size: 12px;
    line-height: 1.4;
    padding: 6px 8px;
    border-radius: 5px;
    background: var(--warn-soft);
  }
  .refused {
    line-height: 1.4;
    padding: 8px 9px;
    border-radius: 5px;
    background: var(--bad-soft);
  }
  .refused::first-letter {
    text-transform: uppercase;
  }
  .ply {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 6px;
    text-align: left;
  }
  .ply b {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ply .badge {
    flex: none;
  }
  .ply.on {
    border-color: var(--accent);
    background: var(--accent-soft);
  }
  .swatch {
    display: inline-block;
    width: 12px;
    height: 3px;
    vertical-align: middle;
  }
  .stage {
    position: relative;
    min-width: 0;
    min-height: 0;
    background: var(--canvas);
  }
  .view {
    position: absolute;
    inset: 0;
    cursor: grab;
  }
  .view.hot {
    cursor: pointer;
  }
  .view :global(canvas) {
    display: block;
    touch-action: none;
  }
  .fit {
    position: absolute;
    top: 10px;
    right: 10px;
  }
  .axes {
    position: absolute;
    left: 10px;
    bottom: 34px;
    width: 74px;
    pointer-events: none;
  }
  .axes line {
    stroke-width: 2;
  }
  .axes text {
    font-size: 11px;
    font-weight: 700;
    text-anchor: middle;
    dominant-baseline: central;
  }
  .axes line.X {
    stroke: #d64545;
  }
  .axes line.Y {
    stroke: #2e9d6a;
  }
  .axes line.Z {
    stroke: #3f7fe0;
  }
  .axes text.X {
    fill: #d64545;
  }
  .axes text.Y {
    fill: #2e9d6a;
  }
  .axes text.Z {
    fill: #3f7fe0;
  }
  .tip {
    position: absolute;
    left: 12px;
    right: 12px;
    bottom: 10px;
    font-size: 12px;
    color: var(--muted);
    pointer-events: none;
  }
  .over {
    position: absolute;
    inset: 0;
    display: grid;
    place-content: center;
    gap: 6px;
    max-width: 460px;
    margin: auto;
    text-align: center;
    pointer-events: none;
  }
  .flat {
    width: 100%;
    height: 170px;
    background: var(--canvas);
    border-radius: 6px;
  }
  .flat path {
    fill: var(--accent-soft);
    stroke: var(--accent);
    stroke-width: 1.4px;
    vector-effect: non-scaling-stroke;
  }
  .dir {
    font-size: 12px;
    color: var(--muted);
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 3px 12px;
    margin: 0;
  }
  dt {
    color: var(--muted);
  }
  dd {
    margin: 0;
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .actions label {
    display: grid;
    gap: 3px;
    color: var(--muted);
    font-size: 12px;
  }
</style>
