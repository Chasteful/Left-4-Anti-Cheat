<script lang="ts">
  import { onMount } from 'svelte'
  import {
    fetchConfig,
    saveConfig,
    type CheckWeight,
    type DetConfig,
  } from './api'

  let { onClose }: { onClose: () => void } = $props()

  let cfg = $state<DetConfig | null>(null)
  let loading = $state(true)
  let saving = $state(false)
  let msg = $state('')
  let err = $state('')

  // rules that are log-only or informational keep a 0 weight in the table, so
  // the operator can see the whole detection surface in one place
  const RULE_HINT: Record<string, string> = {
    ROTATION: 'a view jump of 30°+ with no mouse input',
    AIM_STATISTICS: 'statistical outlier over recent aim deltas',
    AIM_COMPLEX: 'heuristic combination (sync / randomizer)',
    AIM_ANALYSIS: 'outlier / rank analysis flags the sample',
    AIM_CONSTANT: 'constant non-zero rotation deltas',
    AIM_INVALID: 'impossible view angles or pitch',
    AIM_SMOOTH: 'over-smoothed aim easing',
    AIM_FACTOR: 'factor analysis of repeated deltas',
    AIM_BASIC: 'basic heuristic (pitch==0 / gcd / snap)',
    AIMBOT: 'a confirmed hit on a view lined up with no mouse input',
    DUCK_DELAY: 'retired: bit 22 shows up in normal play',
    DISCONNECT: 'reserved',
  }

  async function load(): Promise<void> {
    loading = true
    err = ''
    try {
      cfg = await fetchConfig()
    } catch (e) {
      err = `load failed: ${(e as Error).message}`
    } finally {
      loading = false
    }
  }

  async function save(): Promise<void> {
    if (!cfg) return
    saving = true
    err = ''
    msg = ''
    try {
      const res = await saveConfig(cfg)
      if (!res.ok) {
        err = `not saved: ${res.error ?? 'unknown error'}`
      } else {
        msg = `applied · ${res.weights ?? cfg.weights.length} rules · saved to ${res.saved ?? cfg.path}`
      }
    } catch (e) {
      err = `save failed: ${(e as Error).message}`
    } finally {
      saving = false
    }
  }

  function setWeight(rule: string, value: number): void {
    if (!cfg) return
    const w = cfg.weights.find((x: CheckWeight) => x.rule === rule)
    if (w) w.vl = Number.isFinite(value) ? Math.max(0, Math.floor(value)) : 0
  }

  onMount(load)
</script>

<div class="scrim">
  <button class="backdrop" aria-label="close config" onclick={onClose}></button>
  <div class="panel" role="dialog" aria-modal="true" aria-label="detection config" tabindex="-1">
    <header>
      <b>DETECTION CONFIG</b>
      <span class="path num">{cfg?.path ?? ''}</span>
      <button class="x" onclick={onClose}>close</button>
    </header>

    {#if loading}
      <p class="dim">loading…</p>
    {:else if !cfg}
      <p class="dangertxt">{err || 'no config'}</p>
    {:else}
      <div class="row top">
        <label>
          <span class="k">kick threshold (VL)</span>
          <input class="num" type="number" min="1" max="1000" bind:value={cfg.kick_vl} />
        </label>
        <label>
          <span class="k">notice text</span>
          <input type="text" maxlength="40" bind:value={cfg.notice} />
        </label>
        <label class="chk">
          <input type="checkbox" bind:checked={cfg.notice_reason} />
          <span>show check name to the kicked player</span>
        </label>
        <label class="chk">
          <input type="checkbox" bind:checked={cfg.ban_on_kick} />
          <span>also blacklist on kick</span>
        </label>
        <label class="chk" title="decision traces of every rule in the event feed">
          <input type="checkbox" bind:checked={cfg.debug} />
          <span>debug: explain every decision in the feed</span>
        </label>
      </div>

      <div class="thead">
        <span>rule</span>
        <span>vl</span>
        <span>note</span>
      </div>
      <div class="rules">
        {#each cfg.weights as w (w.rule)}
          <div class="rule" class:zero={w.vl === 0}>
            <span class="name">{w.rule}</span>
            <input
              class="num"
              type="number"
              min="0"
              max="500"
              value={w.vl}
              onchange={(e) => setWeight(w.rule, Number((e.target as HTMLInputElement).value))}
            />
            <span class="hint">{RULE_HINT[w.rule] ?? ''}</span>
          </div>
        {/each}
      </div>
    {/if}

    <footer>
      <span class="msg">{msg}</span>
      <span class="err">{err}</span>
      <button onclick={load} disabled={saving || loading}>reload</button>
      <button class="save" onclick={save} disabled={saving || loading || !cfg}>
        {saving ? 'saving…' : 'apply + save'}
      </button>
    </footer>
  </div>
</div>

<style>
  .scrim {
    position: fixed;
    inset: 0;
    background: rgba(6, 8, 11, 0.72);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 50;
  }
  .backdrop {
    position: absolute;
    inset: 0;
    background: transparent;
    border: 0;
    padding: 0;
    cursor: default;
  }
  .panel {
    position: relative;
    width: min(760px, 92vw);
    max-height: 86vh;
    display: flex;
    flex-direction: column;
    background: var(--bg-raised);
    border: 1px solid var(--line);
    box-shadow: 0 18px 48px rgba(0, 0, 0, 0.5);
  }
  header {
    display: flex;
    align-items: baseline;
    gap: 12px;
    padding: 10px 14px;
    border-bottom: 1px solid var(--line);
  }
  header b {
    color: var(--accent);
    letter-spacing: 0.08em;
    font-size: 12px;
  }
  .path {
    color: var(--text-dim);
    font-size: 11px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .x {
    margin-left: auto;
  }
  .row.top {
    display: grid;
    grid-template-columns: 130px 1fr;
    gap: 8px 14px;
    padding: 12px 14px;
    border-bottom: 1px solid var(--line);
  }
  .row.top label {
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .row.top label.chk {
    flex-direction: row;
    align-items: center;
    gap: 6px;
    grid-column: 1 / -1;
    color: var(--text-dim);
  }
  .k {
    color: var(--text-dim);
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .thead,
  .rule {
    display: grid;
    grid-template-columns: 150px 74px 1fr;
    gap: 10px;
    align-items: center;
  }
  .thead {
    padding: 6px 14px;
    color: var(--text-dim);
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    border-bottom: 1px solid var(--line);
  }
  .rules {
    overflow-y: auto;
    padding: 4px 14px 10px;
  }
  .rule {
    padding: 2px 0;
  }
  .rule.zero .name {
    color: var(--text-dim);
    text-decoration: line-through;
  }
  .name {
    color: var(--accent);
    font-size: 12px;
  }
  .hint {
    color: var(--text-dim);
    font-size: 11px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  input[type='number'] {
    width: 66px;
  }
  input[type='text'] {
    width: 100%;
    max-width: 260px;
  }
  footer {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 14px;
    border-top: 1px solid var(--line);
  }
  .msg {
    color: var(--ok);
    font-size: 11px;
  }
  .err {
    color: var(--bad);
    font-size: 11px;
  }
  .save {
    margin-left: auto;
    border-color: var(--accent);
    color: var(--accent);
  }
  .dim {
    color: var(--text-dim);
    padding: 14px;
  }
  .dangertxt {
    color: var(--bad);
    padding: 14px;
  }
</style>
