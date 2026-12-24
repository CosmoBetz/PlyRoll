<script lang="ts">
  import type { Ply, XY } from "./types";
  import { angleColor, pathD } from "./geo";

  /** A ply turned so its 0° runs left to right, with fibre lines at the ply angle (as in the plybook). */
  let { ply, angle, w = 46, h = 30 }: { ply: Ply; angle: number; w?: number; h?: number } = $props();

  const uid = $props.id();
  const geo = $derived.by(() => {
    const t = (-(ply.ref_deg ?? 0) * Math.PI) / 180;
    const [c, s] = [Math.cos(t), Math.sin(t)];
    // y down for SVG, so nothing needs flipping later.
    const tf = (p: XY): XY => [p[0] * c - p[1] * s, -(p[0] * s + p[1] * c)];
    const outline = ply.outline.map(tf);
    const xs = outline.map((p) => p[0]);
    const ys = outline.map((p) => p[1]);
    const [x0, x1, y0, y1] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
    const k = Math.min((w - 4) / Math.max(x1 - x0, 1e-6), (h - 4) / Math.max(y1 - y0, 1e-6));
    const fit = (p: XY): XY => [w / 2 + (p[0] - (x0 + x1) / 2) * k, h / 2 + (p[1] - (y0 + y1) / 2) * k];
    return pathD(outline.map(fit)) + ply.holes.map((o) => pathD(o.map(tf).map(fit))).join("");
  });
  const hatch = $derived.by(() => {
    const gap = Math.max(3.5, h / 22);
    const r = Math.hypot(w, h) / 2;
    const t = (angle * Math.PI) / 180;
    const [ux, uy] = [Math.cos(t), -Math.sin(t)];
    let d = "";
    for (let i = -Math.ceil(r / gap); i <= Math.ceil(r / gap); i++) {
      const [ox, oy] = [w / 2 - uy * i * gap, h / 2 + ux * i * gap];
      d += `M${ox - ux * r} ${oy - uy * r}L${ox + ux * r} ${oy + uy * r}`;
    }
    return d;
  });
</script>

<svg width={w} height={h} viewBox="0 0 {w} {h}" aria-hidden="true">
  <clipPath id="pi-{uid}"><path d={geo} clip-rule="evenodd" /></clipPath>
  <path d={geo} fill-rule="evenodd" class="fill" />
  {#if ply.ref_deg != null}<path d={hatch} clip-path="url(#pi-{uid})" stroke={angleColor(angle)} />{/if}
  <path d={geo} class="outline" />
</svg>

<style>
  svg {
    display: block;
    flex: none;
  }
  .fill {
    fill: var(--ply-fill);
  }
  .outline {
    fill: none;
    stroke: var(--ink);
  }
</style>
