<script lang="ts">
  import type { AppView, JobSettings, LayupStep, LayupState, Ply } from "./types";
  import { angleColor, fmtAngle } from "./geo";
  import PlyIcon from "./PlyIcon.svelte";

  let {
    view,
    onsave,
    onconfirm,
    onjob,
    onplies,
    keys = true,
  }: {
    view: AppView;
    /** Saves a kit's order and notes; false when it was refused. */
    onsave: (kit: string | null, steps: LayupStep[], notes: string) => Promise<boolean>;
    onconfirm: (kit: string | null, on: boolean) => Promise<boolean>;
    onjob: (job: JobSettings) => void;
    onplies: () => void;
    /** Keyboard shortcuts are active (no dialog open). */
    keys?: boolean;
  } = $props();

  let kitSel = $state<string | null>(null);
  const layup = $derived<LayupState | undefined>(view.layups.find((l) => l.kit === kitSel) ?? view.layups[0]);
  const items = $derived(layup?.items ?? []);
  const plyOf = $derived(new Map<number, Ply>(view.plies.map((p) => [p.id, p])));
  /** Ply numbers: 1 = first on the tool. Instructions have none. */
  const numbers = $derived.by(() => {
    let n = 0;
    return items.map((i) => (i.step.kind === "ply" ? ++n : null));
  });

  let selected = $state<number[]>([]);
  let anchor = $state(0);
  // Another kit, or a list that got shorter: start over.
  let shownKit: string | null | undefined;
  $effect(() => {
    if (layup?.kit !== shownKit) {
      shownKit = layup?.kit;
      selected = [];
    } else if (selected.some((i) => i >= items.length)) selected = [];
  });
  const oneIndex = $derived(selected.length === 1 ? selected[0] : null);
  const one = $derived(oneIndex != null ? items[oneIndex]?.step : undefined);

  const STATUS = { unset: "no order", check: "check order", ok: "confirmed" };
  const BADGE = { unset: "unset", check: "check", ok: "ok" };
  const several = $derived(view.nests.length > 1);
  const matName = (m: string | null | undefined) => m ?? view.nests[0]?.material?.name ?? "";
  const kitName = (k: string | null) => (k == null ? "No kit" : `Kit ${k}`);
  const allOk = $derived(view.layups.every((l) => l.status === "ok"));

  // Plain copies: view data are $state proxies.
  const steps = () => $state.snapshot(items).map((i) => i.step) as LayupStep[];
  const save = (s: LayupStep[]) => onsave(layup!.kit, s, layup!.notes);

  /** Moves the selected rows, as a block, so that it starts before row `to`. */
  async function moveTo(to: number) {
    const sel = [...selected].sort((a, b) => a - b);
    if (!sel.length) return;
    const all = steps();
    const rest = all.filter((_, i) => !sel.includes(i));
    const at = to - sel.filter((i) => i < to).length;
    const next = [...rest.slice(0, at), ...sel.map((i) => all[i]), ...rest.slice(at)];
    if (next.every((s, i) => s === all[i])) return;
    if (await save(next)) {
      selected = sel.map((_, i) => at + i);
      anchor = at;
      reveal(at);
    }
  }
  const first = $derived(selected.length ? Math.min(...selected) : -1);
  const last = $derived(selected.length ? Math.max(...selected) : -1);
  const contiguous = $derived(last - first + 1 === selected.length);
  const canUp = $derived(selected.length > 0 && (first > 0 || !contiguous));
  const canDown = $derived(selected.length > 0 && (last < items.length - 1 || !contiguous));
  // A split selection closes up first, then moves.
  const up = () => canUp && moveTo(contiguous ? first - 1 : first);
  const down = () => canDown && moveTo(contiguous ? last + 2 : last + 1);

  async function addWork() {
    const at = last >= 0 ? last + 1 : items.length;
    const all = steps();
    if (await save([...all.slice(0, at), { kind: "work", text: "Debulk" }, ...all.slice(at)])) {
      selected = [at];
      anchor = at;
      reveal(at);
      setTimeout(() => {
        workInput?.focus();
        workInput?.select();
      });
    }
  }
  const onlyWork = $derived(selected.length > 0 && selected.every((i) => items[i]?.step.kind === "work"));
  async function removeWork() {
    if (!onlyWork) return;
    const gone = new Set(selected);
    if (await save(steps().filter((_, i) => !gone.has(i)))) selected = [];
  }
  async function reverse() {
    if (await save(steps().reverse())) selected = [];
  }
  function setText(raw: string) {
    if (oneIndex == null || !one) return;
    const t = raw.trim();
    const all = steps();
    const s = all[oneIndex];
    if (s.kind === "work") {
      if (!t || t === s.text) return;
      s.text = t;
    } else {
      if (t === (s.note ?? "")) return;
      s.note = t;
    }
    save(all);
  }
  function setNotes(raw: string) {
    if (layup && raw.trim() !== layup.notes) onsave(layup.kit, steps(), raw);
  }

  // ---- selecting and dragging (pointer events: the window's file drop takes HTML drag and drop)
  let list = $state<HTMLElement>();
  let workInput = $state<HTMLInputElement>();
  let press: { i: number; y: number; id: number } | null = null;
  let drop = $state<number | null>(null);
  let dragged = false;

  function click(e: MouseEvent, i: number) {
    if (dragged) return;
    if (e.shiftKey) {
      const [a, b] = [Math.min(anchor, i), Math.max(anchor, i)];
      selected = Array.from({ length: b - a + 1 }, (_, k) => a + k);
    } else if (e.metaKey || e.ctrlKey) {
      selected = selected.includes(i) ? selected.filter((x) => x !== i) : [...selected, i];
      anchor = i;
    } else {
      selected = [i];
      anchor = i;
    }
  }
  const rows = () => (list ? [...list.querySelectorAll<HTMLElement>("[data-row]")] : []);
  function reveal(i: number) {
    setTimeout(() => rows()[i]?.scrollIntoView({ block: "nearest" }));
  }
  function down0(e: PointerEvent, i: number) {
    dragged = false;
    if (e.button === 0 && !e.shiftKey && !e.metaKey && !e.ctrlKey) press = { i, y: e.clientY, id: e.pointerId };
  }
  function move(e: PointerEvent) {
    if (!press || !list) return;
    if (drop == null) {
      if (Math.abs(e.clientY - press.y) < 5) return;
      if (!selected.includes(press.i)) {
        selected = [press.i];
        anchor = press.i;
      }
      dragged = true;
      list.setPointerCapture(press.id);
    }
    const box = list.getBoundingClientRect();
    if (e.clientY < box.top + 30) list.scrollTop -= 12;
    else if (e.clientY > box.bottom - 30) list.scrollTop += 12;
    const at = rows().findIndex((r) => {
      const b = r.getBoundingClientRect();
      return e.clientY < b.top + b.height / 2;
    });
    drop = at < 0 ? items.length : at;
  }
  function release() {
    const to = drop;
    press = null;
    drop = null;
    if (to != null) moveTo(to);
  }
  function cancel() {
    press = null;
    drop = null;
  }

  function onkeydown(e: KeyboardEvent) {
    if (!keys || !layup) return;
    const t = e.target as HTMLElement;
    if (["INPUT", "TEXTAREA", "SELECT"].includes(t.tagName)) {
      if (e.key === "Escape") t.blur();
      return;
    }
    if (e.key === "Escape") {
      if (drop != null) cancel();
      else selected = [];
    } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "a") {
      e.preventDefault();
      selected = items.map((_, i) => i);
    } else if (e.metaKey || e.ctrlKey) {
      return;
    } else if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      const dir = e.key === "ArrowUp" ? -1 : 1;
      if (e.altKey) {
        if (dir < 0) up();
        else down();
      } else {
        const from = selected.length ? (dir < 0 ? first : last) : dir < 0 ? items.length : -1;
        const i = Math.max(0, Math.min(items.length - 1, from + dir));
        selected = e.shiftKey ? [...new Set([...selected, i])] : [i];
        if (!e.shiftKey) anchor = i;
        reveal(i);
      }
    } else if ((e.key === "Backspace" || e.key === "Delete") && onlyWork) {
      e.preventDefault();
      removeWork();
    }
  }
</script>

<svelte:window {onkeydown} />

{#if !layup}
  <div class="none">
    <p>No plies to lay up yet. Give the plies angles and quantities first.</p>
    <button class="primary" onclick={onplies}>Go to the plies</button>
  </div>
{:else}
  <div class="layup">
    <aside class="kits">
      <h4>Kits</h4>
      {#each view.layups as l (l.kit)}
        <button class="kit" class:on={l === layup} onclick={() => (kitSel = l.kit)}>
          <b>{kitName(l.kit)}</b>
          <span class="muted">{l.plies} {l.plies === 1 ? "ply" : "plies"}</span>
          <span class="badge {BADGE[l.status]}">{STATUS[l.status]}</span>
        </button>
      {/each}
      <p class="hint">Each kit is one layup with its own order. Set kits and quantities in the ply angle table.</p>
      <section>
        <h4>Plybook</h4>
        <label class="check"
          ><input type="checkbox" checked={!!view.job.plybook} onchange={(e) => onjob({ ...view.job, plybook: e.currentTarget.checked })} /> Export plybook.pdf with the
          cut files</label
        >
        <p class="hint">
          A layup sheet per kit and set with cut numbers and tick boxes, then a drawing of every ply in this order.
          {#if view.job.plybook && !allOk}<b class="warn">Confirm the order of every kit before exporting.</b>{/if}
        </p>
      </section>
    </aside>

    <section class="stage">
      <div class="bar">
        <b>{kitName(layup.kit)}</b>
        <button onclick={up} disabled={!canUp} title="Move the selected rows up (⌥↑)">Up</button>
        <button onclick={down} disabled={!canDown} title="Move the selected rows down (⌥↓)">Down</button>
        <button onclick={() => moveTo(0)} disabled={!canUp} title="Lay the selected plies first">To start</button>
        <button onclick={() => moveTo(items.length)} disabled={!canDown} title="Lay the selected plies last">To end</button>
        <span class="spacer"></span>
        <button onclick={reverse} title="Turn the whole order around, for a list written from the outside in">Reverse all</button>
        <button onclick={addWork} title="A debulk, core, film… after the selected row. Not cut from the roll.">Add instruction</button>
      </div>
      {#if layup.changes.length}
        <div class="changed"><b>The plies changed since this order was saved.</b> {layup.changes.join(" · ")}. Check the order and confirm it again.</div>
      {/if}
      <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
      <ol bind:this={list} class:dragging={drop != null} onpointermove={move} onpointerup={release} onpointercancel={cancel}>
        <li class="end">Tool surface: ply 1 goes down first</li>
        {#each items as item, i (i)}
          {@const s = item.step}
          {@const ply = s.kind === "ply" ? plyOf.get(s.ply) : undefined}
          <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
          <li
            data-row
            class="row"
            class:sel={selected.includes(i)}
            class:work={s.kind === "work"}
            class:before={drop === i}
            class:after={drop === items.length && i === items.length - 1}
            onpointerdown={(e) => down0(e, i)}
            onclick={(e) => click(e, i)}
          >
            <span class="grip" aria-hidden="true">⠿</span>
            <span class="no">{numbers[i] ?? ""}</span>
            {#if s.kind === "ply"}
              {#if ply}<PlyIcon {ply} angle={s.angle_deg} />{/if}
              <span class="name">{ply?.name ?? "?"}</span>
              <span class="angle"><span class="swatch" style="background:{angleColor(s.angle_deg)}"></span>{fmtAngle(s.angle_deg, true)}</span>
              {#if several}<span class="mat" title={matName(s.material)}>{matName(s.material)}</span>{/if}
              {#if item.added}<span class="badge check">new</span>{/if}
              <span class="note" title={s.note}>{s.note ?? ""}</span>
            {:else}
              <span class="text">{s.text}</span>
            {/if}
          </li>
        {/each}
      </ol>
    </section>

    <aside class="detail">
      <div class="state {layup.status}">
        {#if layup.status === "ok"}
          ✓ Order confirmed
        {:else if layup.status === "unset"}
          Listed in project order. Put the plies in the order they are laid, then confirm.
        {:else}
          Not confirmed yet.
        {/if}
      </div>
      {#if layup.status === "ok"}
        <button onclick={() => onconfirm(layup!.kit, false)}>Take back</button>
      {:else}
        <button class="primary big" onclick={() => onconfirm(layup!.kit, true)}>Confirm order</button>
      {/if}

      <section>
        <h4>Selected</h4>
        {#if one && oneIndex != null}
          {#key `${layup.kit}|${oneIndex}|${one.kind}`}
            {#if one.kind === "ply"}
              {@const ply = plyOf.get(one.ply)}
              {#if ply}
                <div class="big-icon"><PlyIcon {ply} angle={one.angle_deg} w={240} h={130} /></div>
                <p class="cap"><b>{numbers[oneIndex]}. {ply.name}</b> {fmtAngle(one.angle_deg, true)}{several ? ` · ${matName(one.material)}` : ""}</p>
                <p class="hint">0° runs left to right.</p>
              {/if}
              <label>Note<input value={one.note ?? ""} maxlength="500" placeholder="Where or how to lay it" onchange={(e) => setText(e.currentTarget.value)} /></label>
            {:else}
              <label>Instruction<input bind:this={workInput} value={one.text} maxlength="500" onchange={(e) => setText(e.currentTarget.value)} /></label>
              <button class="link" onclick={removeWork}>Remove the instruction</button>
            {/if}
          {/key}
        {:else if selected.length}
          <p class="hint">{selected.length} rows. Drag them, or move them with Up and Down.</p>
        {:else}
          <p class="hint">Drag rows to order them. Click selects, ⇧-click a range, ⌘-click adds. ⌥↑ and ⌥↓ move the selection.</p>
        {/if}
      </section>

      <section>
        <h4>Layup notes</h4>
        {#key layup.kit}
          <textarea rows="5" maxlength="2000" value={layup.notes} placeholder="Printed at the top of the layup sheet" onchange={(e) => setNotes(e.currentTarget.value)}></textarea>
        {/key}
      </section>
    </aside>
  </div>
{/if}

<style>
  .layup {
    display: grid;
    grid-template-columns: 240px 1fr 290px;
    min-height: 0;
    height: 100%;
  }
  .none {
    display: grid;
    place-content: center;
    justify-items: center;
    color: var(--muted);
  }
  aside {
    background: var(--panel);
    padding: 12px 14px;
    overflow-y: auto;
  }
  .kits {
    border-right: 1px solid var(--line);
  }
  .detail {
    border-left: 1px solid var(--line);
  }
  aside section {
    border-top: 1px solid var(--line);
    margin-top: 14px;
    padding-top: 12px;
  }
  h4 {
    margin: 0 0 8px;
    font-size: 11px;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--muted);
  }
  .kit {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 4px;
    text-align: left;
  }
  .kit .badge {
    margin-left: auto;
  }
  .kit.on {
    border-color: var(--accent);
    background: var(--accent-soft);
  }
  .muted,
  .hint {
    color: var(--muted);
    font-size: 12px;
  }
  .warn {
    color: var(--warn);
  }
  .check {
    display: flex;
    gap: 6px;
    align-items: baseline;
  }
  .stage {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    background: var(--canvas);
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 10px;
    border-bottom: 1px solid var(--line);
    background: var(--panel);
  }
  .bar b {
    margin-right: 6px;
  }
  .spacer {
    flex: 1;
  }
  .changed {
    background: var(--warn-soft);
    padding: 8px 12px;
    font-size: 12px;
  }
  ol {
    list-style: none;
    margin: 0;
    padding: 8px 12px 20px;
    overflow-y: auto;
    flex: 1;
    min-height: 0;
    user-select: none;
    -webkit-user-select: none;
  }
  .end {
    font-size: 11px;
    color: var(--muted);
    border-bottom: 3px solid var(--line-strong);
    padding: 2px 4px 4px;
    margin-bottom: 4px;
  }
  .row {
    position: relative;
    display: flex;
    align-items: center;
    gap: 10px;
    height: 40px;
    padding: 0 10px 0 6px;
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 6px;
    margin-bottom: 3px;
    cursor: grab;
  }
  .dragging .row {
    cursor: grabbing;
  }
  .row.work {
    background: var(--warn-soft);
  }
  .row.sel {
    border-color: var(--accent);
    background: var(--accent-soft);
  }
  .row.before::before,
  .row.after::after {
    content: "";
    position: absolute;
    left: 0;
    right: 0;
    height: 3px;
    border-radius: 2px;
    background: var(--accent);
  }
  .row.before::before {
    top: -4px;
  }
  .row.after::after {
    bottom: -4px;
  }
  .grip {
    color: var(--line-strong);
  }
  .no {
    width: 26px;
    text-align: right;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
  }
  .name {
    font-weight: 600;
    width: 150px;
    flex: none;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .angle {
    display: flex;
    align-items: center;
    gap: 5px;
    width: 64px;
    flex: none;
  }
  .mat {
    width: 120px;
    flex: none;
    font-size: 12px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .swatch {
    width: 9px;
    height: 9px;
    border-radius: 2px;
  }
  .note,
  .text {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .note {
    color: var(--muted);
    font-size: 12px;
  }
  .text {
    font-weight: 600;
  }
  .state {
    border-radius: 6px;
    padding: 8px 10px;
    margin-bottom: 8px;
    background: var(--warn-soft);
  }
  .state.ok {
    background: var(--ok-soft);
    color: var(--ok);
    font-weight: 600;
  }
  .big {
    width: 100%;
    padding: 8px;
  }
  .big-icon {
    background: var(--canvas);
    border-radius: 6px;
    display: grid;
    place-items: center;
    padding: 6px;
  }
  .cap {
    margin: 8px 0 0;
  }
  p.hint {
    margin: 4px 0 8px;
    line-height: 1.45;
  }
  label:not(.check) {
    display: grid;
    gap: 4px;
    font-size: 12px;
    color: var(--muted);
  }
  textarea {
    width: 100%;
    resize: vertical;
    font: inherit;
    color: var(--ink);
    background: var(--field);
    border: 1px solid var(--line-strong);
    border-radius: 5px;
    padding: 6px;
  }
  .link {
    border: none;
    background: none;
    color: var(--accent);
    padding: 6px 0;
    text-decoration: underline;
    font-size: 12px;
  }
</style>
